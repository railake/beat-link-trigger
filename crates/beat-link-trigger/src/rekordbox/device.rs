//! The rekordbox libraries on the USB and SD media in the players.
//!
//! Each rekordbox export holds its own database, `PIONEER/rekordbox/export.pdb`,
//! and every player shares its media over NFS so that other players can load from
//! it. We download that database the same way (see [`beat_link::nfs`]) and turn it
//! into the same [`Library`] the collection browser shows: every track with its
//! artist, album, genre, key, BPM, rating, color and the rest, the playlist folders
//! and playlists, and the histories.
//!
//! Some networks or firewalls block NFS, and media exported only as Device Library
//! Plus has no `export.pdb`. Then we fall back to browsing the player's database
//! server menus, as another player would: that lists every track's title and
//! artist and the playlists, but not the other columns.
//!
//! Either way the tracks keep the ids they have on that media, so loading one onto
//! a deck needs no searching (see [`DeckLoader::load_exact`](super::loader::DeckLoader::load_exact)).

use super::loader::{mounted_media, slot_mounted, Media};
use super::model::{Library, Node, NodeKind, Track, Tree};
use beat_link::listeners::ListenerId;
use beat_link::menu_loader::{self, sort, MediaTrack, PlaylistItem};
use beat_link::nfs::{self, EXPORT_PDB_PATH};
use beat_link::packets::{DeviceAnnouncement, DeviceUpdate, TrackSourceSlot};
use beat_link::pdb::{Database, EntryRow};
use beat_link::ProDjLink;
use parking_lot::{Mutex, MutexGuard};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Instant;

/// The most playlist folders and playlists we read through the database server
/// menus, so a huge or looping tree cannot keep us busy forever.
const MAX_MENU_LISTS: usize = 5000;
/// The deepest playlist folder nesting we follow through the menus.
const MAX_MENU_DEPTH: usize = 32;

/// How a media's library was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// Its `export.pdb`, downloaded over NFS: everything rekordbox exported.
    Database,
    /// The player's database server menus: titles, artists and playlists only.
    Menus,
}

/// The library of one media.
#[derive(Debug)]
pub struct MediaLibrary {
    pub media: Media,
    pub library: Arc<Library>,
    pub via: Via,
    /// Why the database could not be downloaded, when we fell back to the menus.
    pub note: Option<String>,
}

/// Where reading a media's library has got to.
#[derive(Debug, Clone)]
pub enum MediaState {
    Reading {
        step: String,
        /// How much of the database has been downloaded, from 0 to 1, once known.
        progress: Option<f32>,
    },
    Ready(Arc<MediaLibrary>),
    Failed(String),
}

type Slot = (u8, TrackSourceSlot);

/// The libraries of the media in the players, read in the background on request
/// and forgotten when the media is removed.
pub struct MediaLibraries {
    link: Arc<ProDjLink>,
    states: Mutex<HashMap<Slot, MediaState>>,
    /// When the network session the states belong to started. Media may change
    /// while we are offline without our hearing of it, so states from an earlier
    /// session are forgotten.
    session: AtomicU64,
    listener: Mutex<Option<ListenerId>>,
    lost_listener: Mutex<Option<ListenerId>>,
    /// The latest read started for each media. A read overtaken by a newer one (the
    /// media was swapped while it ran) must not overwrite that one's state.
    reads: Mutex<HashMap<Slot, u64>>,
    next_read: AtomicU64,
}

impl MediaLibraries {
    pub fn new(link: Arc<ProDjLink>) -> Arc<MediaLibraries> {
        let session = AtomicU64::new(link.device_finder.start_time());
        let libraries = Arc::new(MediaLibraries {
            link,
            states: Mutex::new(HashMap::new()),
            session,
            listener: Mutex::new(None),
            lost_listener: Mutex::new(None),
            reads: Mutex::new(HashMap::new()),
            next_read: AtomicU64::new(0),
        });
        // Forget a media's library as soon as its player reports it gone.
        let weak: Weak<MediaLibraries> = Arc::downgrade(&libraries);
        let id = libraries
            .link
            .virtual_cdj
            .update
            .add(move |update: &DeviceUpdate| {
                let (Some(libraries), DeviceUpdate::Cdj(status)) = (weak.upgrade(), update) else {
                    return;
                };
                let player = status.header.device_number;
                libraries
                    .states
                    .lock()
                    .retain(|&(p, slot), _| p != player || slot_mounted(status, slot));
            });
        *libraries.listener.lock() = Some(id);
        // A player that leaves the network may come back with other media in the
        // same slot, without reporting it removed.
        let weak: Weak<MediaLibraries> = Arc::downgrade(&libraries);
        let lost = libraries
            .link
            .device_finder
            .device_lost
            .add(move |a: &DeviceAnnouncement| {
                if let Some(libraries) = weak.upgrade() {
                    libraries.states.lock().retain(|&(p, _), _| p != a.number);
                }
            });
        *libraries.lost_listener.lock() = Some(lost);
        libraries
    }

    /// The states of this network session's media.
    fn current(&self) -> MutexGuard<'_, HashMap<Slot, MediaState>> {
        let mut states = self.states.lock();
        let session = self.link.device_finder.start_time();
        if self.session.swap(session, Ordering::AcqRel) != session {
            states.clear();
        }
        states
    }

    /// The rekordbox media mounted in the players.
    pub fn media(&self) -> Vec<Media> {
        mounted_media(&self.link)
    }

    /// Where reading a media's library has got to, if it has been asked for.
    pub fn state(&self, media: &Media) -> Option<MediaState> {
        self.current().get(&(media.player, media.slot)).cloned()
    }

    /// Record a library as read, for tests that cannot reach a player.
    #[cfg(test)]
    pub(crate) fn insert_ready(&self, library: Arc<MediaLibrary>) {
        self.current().insert(
            (library.media.player, library.media.slot),
            MediaState::Ready(library),
        );
    }

    /// Whether any library is being read.
    pub fn is_busy(&self) -> bool {
        self.current()
            .values()
            .any(|s| matches!(s, MediaState::Reading { .. }))
    }

    /// Update the state of a media being read by the read `token`, unless the media
    /// has been removed (or we went offline) or a newer read of it has started.
    /// Returns whether the state was updated.
    fn set_state(&self, key: Slot, token: u64, state: MediaState) -> bool {
        let mut states = self.current();
        if self.reads.lock().get(&key) != Some(&token) {
            return false;
        }
        let Some(current) = states.get_mut(&key) else {
            return false;
        };
        *current = state;
        true
    }

    /// Mark a media as being read, unless it already is. Returns the new read's token.
    fn begin_read(&self, media: &Media) -> Option<u64> {
        let key = (media.player, media.slot);
        let mut states = self.current();
        if matches!(states.get(&key), Some(MediaState::Reading { .. })) {
            return None;
        }
        states.insert(
            key,
            MediaState::Reading {
                step: format!("Connecting to {}…", media.description),
                progress: None,
            },
        );
        let token = self.next_read.fetch_add(1, Ordering::Relaxed);
        self.reads.lock().insert(key, token);
        Some(token)
    }

    /// Start reading a media's library in the background, unless it is already
    /// being read. Reads it again if it was read before.
    pub fn read(self: &Arc<Self>, media: &Media) {
        let key = (media.player, media.slot);
        let Some(token) = self.begin_read(media) else {
            return;
        };
        let (me, media) = (self.clone(), media.clone());
        std::thread::spawn(move || {
            let started = Instant::now();
            let result = me.fetch(&media, token);
            let state = match result {
                Ok(library) => {
                    log::info!(
                        "Read {} tracks from {} ({:?}) in {:?}",
                        library.library.tracks.len(),
                        media.description,
                        library.via,
                        started.elapsed()
                    );
                    MediaState::Ready(Arc::new(library))
                }
                Err(message) => {
                    log::warn!(
                        "Unable to read the library of {}: {message}",
                        media.description
                    );
                    MediaState::Failed(message)
                }
            };
            // Dropped if the media was removed (or we went offline) or read again
            // while we read it.
            me.set_state(key, token, state);
        });
    }

    fn fetch(&self, media: &Media, token: u64) -> Result<MediaLibrary, String> {
        if !self.link.virtual_cdj.is_running() {
            return Err(
                "Beat Link Trigger is offline. Go online to browse the players' media.".into(),
            );
        }
        let key = (media.player, media.slot);
        let address = self
            .link
            .device_finder
            .latest_announcement_from(media.player)
            .map(|a| a.address)
            .ok_or_else(|| format!("Player {} is no longer on the network.", media.player))?;
        let downloading = format!(
            "Downloading the rekordbox database from {}…",
            media.description
        );
        self.set_state(
            key,
            token,
            MediaState::Reading {
                step: downloading.clone(),
                progress: None,
            },
        );
        let downloaded = nfs::fetch_file(address, media.slot, EXPORT_PDB_PATH, |done, total| {
            let progress = (total > 0).then(|| done as f32 / total as f32);
            self.set_state(
                key,
                token,
                MediaState::Reading {
                    step: downloading.clone(),
                    progress,
                },
            );
        });
        let problem = match downloaded {
            Ok(bytes) => match Database::parse(&bytes) {
                Ok(db) => {
                    let library = library_from_database(&db, &media.description);
                    return Ok(MediaLibrary {
                        media: media.clone(),
                        library: Arc::new(library),
                        via: Via::Database,
                        note: None,
                    });
                }
                Err(e) => format!("its rekordbox database could not be read ({e})"),
            },
            Err(e) => format!("its rekordbox database could not be downloaded ({e})"),
        };
        log::info!(
            "Browsing the menus of {} instead, because {problem}.",
            media.description
        );
        self.set_state(
            key,
            token,
            MediaState::Reading {
                step: format!(
                    "Reading the track list and playlists of {}…",
                    media.description
                ),
                progress: None,
            },
        );
        let listing = self
            .link
            .metadata_finder
            .with_client(media.player, |client| read_menus(client, media.slot))
            .map_err(|e| format!("Unable to read {}: {problem}, and its player's database server failed too ({e}).", media.description))?;
        let library = library_from_menus(&listing, &media.description);
        let note = format!("Showing titles, artists and playlists only, because {problem}.");
        Ok(MediaLibrary {
            media: media.clone(),
            library: Arc::new(library),
            via: Via::Menus,
            note: Some(note),
        })
    }
}

impl Drop for MediaLibraries {
    fn drop(&mut self) {
        if let Some(id) = self.listener.lock().take() {
            self.link.virtual_cdj.update.remove(id);
        }
        if let Some(id) = self.lost_listener.lock().take() {
            self.link.device_finder.device_lost.remove(id);
        }
    }
}

/// A file's type, as rekordbox shows it: its extension in capitals.
fn file_type(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_uppercase())
        .unwrap_or_default()
}

/// The entries of each list, in list order.
fn entries_by_list(
    entries: &[EntryRow],
    by_id: &HashMap<String, usize>,
) -> HashMap<u32, Vec<usize>> {
    let mut sorted: Vec<&EntryRow> = entries.iter().collect();
    sorted.sort_by_key(|e| (e.list_id, e.index));
    let mut lists: HashMap<u32, Vec<usize>> = HashMap::new();
    for e in sorted {
        if let Some(&track) = by_id.get(&e.track_id.to_string()) {
            lists.entry(e.list_id).or_default().push(track);
        }
    }
    lists
}

/// Build the library a media's `export.pdb` describes. `origin` names the media
/// (it keeps node ids distinct between media).
pub fn library_from_database(db: &Database, origin: &str) -> Library {
    let name = |table: &HashMap<u32, String>, id: u32| table.get(&id).cloned().unwrap_or_default();
    let mut ids: Vec<u32> = db.tracks.keys().copied().collect();
    ids.sort_unstable();
    let tracks = ids
        .iter()
        .map(|id| {
            let t = &db.tracks[id];
            let file_name = if t.filename.is_empty() {
                t.file_path
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_string()
            } else {
                t.filename.clone()
            };
            Track {
                id: id.to_string(),
                title: t.title.clone(),
                artist: name(&db.artists, t.artist_id),
                album: name(&db.albums, t.album_id),
                genre: name(&db.genres, t.genre_id),
                label: name(&db.labels, t.label_id),
                remixer: name(&db.artists, t.remixer_id),
                original_artist: name(&db.artists, t.original_artist_id),
                composer: name(&db.artists, t.composer_id),
                mix_name: t.mix_name.clone(),
                comments: t.comment.clone(),
                key: name(&db.keys, t.key_id),
                key_id: if t.key_id == 0 {
                    String::new()
                } else {
                    t.key_id.to_string()
                },
                bpm_x100: t.tempo,
                length: u32::from(t.duration),
                rating: t.rating.min(5),
                color: if t.color_id <= 8 { t.color_id } else { 0 },
                date_added: t.date_added.clone(),
                release_date: t.release_date.clone(),
                year: u32::from(t.year),
                play_count: u32::from(t.play_count),
                bitrate: t.bitrate,
                sample_rate: t.sample_rate,
                bit_depth: u32::from(t.sample_depth),
                file_type: file_type(&file_name),
                file_name,
                location: t.file_path.clone(),
                file_size: u64::from(t.file_size),
                track_number: t.track_number,
                disc_number: u32::from(t.disc_number),
                isrc: t.isrc.clone(),
                analyzed: !t.analyze_path.is_empty(),
                ..Track::default()
            }
        })
        .collect();
    let mut library = Library {
        tracks,
        source: PathBuf::from(origin),
        loaded_at: Some(chrono::Local::now()),
        ..Library::default()
    };
    library.index();

    // The playlist tree: each folder's children in rekordbox's order.
    let mut rows: Vec<_> = db.playlists.iter().collect();
    rows.sort_by_key(|p| (p.parent_id, p.sort_order, p.id));
    let mut playlist_entries = entries_by_list(&db.playlist_entries, &library.by_id);
    let index_of: HashMap<u32, usize> = rows.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
    let mut playlists = Tree::default();
    for p in &rows {
        playlists.nodes.push(Node {
            id: format!("{origin}/playlist/{}", p.id),
            name: p.name.clone(),
            kind: if p.is_folder {
                NodeKind::Folder
            } else {
                NodeKind::List
            },
            children: Vec::new(),
            entries: if p.is_folder {
                Vec::new()
            } else {
                playlist_entries.remove(&p.id).unwrap_or_default()
            },
        });
    }
    for (i, p) in rows.iter().enumerate() {
        match index_of.get(&p.parent_id) {
            Some(&parent) if p.parent_id != 0 && parent != i && rows[parent].is_folder => {
                playlists.nodes[parent].children.push(i)
            }
            _ => playlists.roots.push(i),
        }
    }
    library.playlists = playlists;

    let mut history_entries = entries_by_list(&db.history_entries, &library.by_id);
    let mut histories: Vec<_> = db.histories.iter().collect();
    histories.sort_by_key(|h| h.id);
    library.histories = Tree {
        roots: (0..histories.len()).collect(),
        nodes: histories
            .iter()
            .map(|h| Node {
                id: format!("{origin}/history/{}", h.id),
                name: h.name.clone(),
                kind: NodeKind::List,
                children: Vec::new(),
                entries: history_entries.remove(&h.id).unwrap_or_default(),
            })
            .collect(),
    };
    library
}

/// What a player's database server menus told us about a media.
#[derive(Debug, Clone, Default)]
pub struct MenuListing {
    pub tracks: Vec<MediaTrack>,
    /// Each folder's items (0 is the top level), in menu order.
    pub folders: HashMap<u32, Vec<PlaylistItem>>,
    /// Each playlist's track ids, in playlist order.
    pub playlists: HashMap<u32, Vec<u32>>,
}

/// Read a media's tracks and playlist tree through a player's database server.
fn read_menus(
    client: &mut beat_link::dbserver::Client,
    slot: TrackSourceSlot,
) -> std::io::Result<MenuListing> {
    let mut listing = MenuListing {
        tracks: menu_loader::list_tracks(client, slot, sort::TITLE)?,
        ..MenuListing::default()
    };
    let mut pending = vec![(0u32, 0usize)];
    let mut lists = 0;
    while let Some((folder, depth)) = pending.pop() {
        let items = match menu_loader::list_playlist_folder(client, slot, folder) {
            Ok(items) => items,
            // The track list is still worth showing without the playlists.
            Err(e) if folder == 0 => {
                log::warn!("Unable to list the playlists: {e}");
                break;
            }
            Err(e) => return Err(e),
        };
        for item in &items {
            lists += 1;
            if lists > MAX_MENU_LISTS {
                log::warn!("Stopped reading playlists after {MAX_MENU_LISTS}.");
                return Ok(listing);
            }
            if item.is_folder {
                if depth < MAX_MENU_DEPTH
                    && !listing.folders.contains_key(&item.id)
                    && item.id != folder
                {
                    pending.push((item.id, depth + 1));
                }
            } else if let std::collections::hash_map::Entry::Vacant(entry) =
                listing.playlists.entry(item.id)
            {
                let tracks = menu_loader::list_playlist_tracks(client, slot, item.id)?;
                entry.insert(tracks.iter().map(|t| t.rekordbox_id).collect());
            }
        }
        listing.folders.insert(folder, items);
    }
    Ok(listing)
}

/// Build the library a player's menus describe (titles, artists and playlists).
pub fn library_from_menus(listing: &MenuListing, origin: &str) -> Library {
    let mut seen = std::collections::HashSet::new();
    let tracks = listing
        .tracks
        .iter()
        .filter(|t| seen.insert(t.rekordbox_id))
        .map(|t| Track {
            id: t.rekordbox_id.to_string(),
            title: t.title.clone(),
            artist: t.label2.clone(),
            ..Track::default()
        })
        .collect();
    let mut library = Library {
        tracks,
        source: PathBuf::from(origin),
        loaded_at: Some(chrono::Local::now()),
        ..Library::default()
    };
    library.index();
    let mut tree = Tree::default();
    let roots = add_menu_folder(
        &mut tree,
        listing,
        &library,
        origin,
        0,
        &mut std::collections::HashSet::new(),
    );
    library.playlists = Tree { roots, ..tree };
    library
}

fn add_menu_folder(
    tree: &mut Tree,
    listing: &MenuListing,
    library: &Library,
    origin: &str,
    folder: u32,
    visited: &mut std::collections::HashSet<u32>,
) -> Vec<usize> {
    if !visited.insert(folder) {
        return Vec::new();
    }
    let Some(items) = listing.folders.get(&folder) else {
        return Vec::new();
    };
    let mut children = Vec::new();
    for item in items {
        let index = tree.nodes.len();
        let kind = if item.is_folder {
            NodeKind::Folder
        } else {
            NodeKind::List
        };
        let entries = if item.is_folder {
            Vec::new()
        } else {
            let ids = listing
                .playlists
                .get(&item.id)
                .map(Vec::as_slice)
                .unwrap_or_default();
            ids.iter()
                .filter_map(|id| library.by_id.get(&id.to_string()).copied())
                .collect()
        };
        tree.nodes.push(Node {
            id: format!("{origin}/playlist/{}", item.id),
            name: item.name.clone(),
            kind,
            children: Vec::new(),
            entries,
        });
        if item.is_folder {
            tree.nodes[index].children =
                add_menu_folder(tree, listing, library, origin, item.id, visited);
        }
        children.push(index);
    }
    children
}

#[cfg(test)]
mod tests {
    use super::*;
    use beat_link::network::NetworkConfig;
    use beat_link::pdb::writer::{Builder, Track as PdbTrack};

    fn usb(player: u8) -> Media {
        Media {
            player,
            slot: TrackSourceSlot::UsbSlot,
            description: format!("player {player} USB"),
            device_name: "CDJ-3000".into(),
        }
    }

    fn ready(media: &Media, note: &str) -> Arc<MediaLibrary> {
        Arc::new(MediaLibrary {
            media: media.clone(),
            library: Arc::new(Library::default()),
            via: Via::Database,
            note: Some(note.into()),
        })
    }

    fn note(libraries: &MediaLibraries, media: &Media) -> Option<String> {
        match libraries.state(media)? {
            MediaState::Ready(library) => library.note.clone(),
            other => Some(format!("{other:?}")),
        }
    }

    #[test]
    fn a_read_overtaken_by_a_newer_one_is_dropped() {
        let libraries = MediaLibraries::new(ProDjLink::new(NetworkConfig::default()));
        let media = usb(2);
        let key = (media.player, media.slot);
        let old = libraries.begin_read(&media).expect("a read");
        assert_eq!(libraries.begin_read(&media), None, "already being read");

        // The media is swapped while the first read downloads, and read again.
        libraries.states.lock().remove(&key);
        let new = libraries.begin_read(&media).expect("a second read");
        let reading = |step: &str| MediaState::Reading {
            step: step.into(),
            progress: None,
        };
        assert!(!libraries.set_state(key, old, reading("old progress")));
        assert!(libraries.set_state(key, new, reading("new progress")));
        assert!(libraries.set_state(key, new, MediaState::Ready(ready(&media, "new"))));
        // The old read finishing last must not replace the new media's library.
        assert!(!libraries.set_state(key, old, MediaState::Ready(ready(&media, "old"))));
        assert!(!libraries.set_state(key, old, reading("old progress")));
        assert_eq!(note(&libraries, &media).as_deref(), Some("new"));
    }

    #[test]
    fn forgets_the_media_of_a_player_that_leaves() {
        let link = ProDjLink::new(NetworkConfig::default());
        let libraries = MediaLibraries::new(link.clone());
        let (two, three) = (usb(2), usb(3));
        libraries.insert_ready(ready(&two, "two"));
        libraries.insert_ready(ready(&three, "three"));
        link.device_finder.device_lost.deliver(&DeviceAnnouncement {
            address: std::net::Ipv4Addr::new(169, 254, 0, 2),
            timestamp: 0,
            name: "CDJ-3000".into(),
            number: 2,
            bytes: Vec::new(),
        });
        assert_eq!(note(&libraries, &two), None);
        assert_eq!(note(&libraries, &three).as_deref(), Some("three"));

        let listeners = link.device_finder.device_lost.len();
        drop(libraries);
        assert_eq!(link.device_finder.device_lost.len(), listeners - 1);
    }

    fn sample_database() -> Database {
        let mut b = Builder::default();
        b.artist(1, "Gareth Emery")
            .artist(2, "Christina Novelli")
            .album(5, "Drive")
            .genre(7, "Trance")
            .label(9, "Garuda")
            .key(3, "8A")
            .color(1, "Pink");
        for (id, title, artist) in [
            (10u32, "Concrete Angel", 1u32),
            (11, "Lights & Thunder", 1),
            (12, "Save Me", 2),
        ] {
            b.track(&PdbTrack {
                id,
                title: title.into(),
                artist_id: artist,
                album_id: 5,
                genre_id: 7,
                label_id: 9,
                key_id: 3,
                color_id: 1,
                duration: 300 + id as u16,
                tempo: 13_000,
                rating: 4,
                year: 2012,
                filename: format!("{title}.flac"),
                file_path: format!("/Contents/{title}.flac"),
                analyze_path: "/PIONEER/USBANLZ/x/ANLZ0000.DAT".into(),
                ..Default::default()
            });
        }
        b.playlist(1, 0, 0, true, "Gigs")
            .playlist(2, 1, 0, false, "Berlin")
            .playlist(3, 0, 1, false, "Warmup")
            .playlist(4, 1, 1, true, "Empty");
        b.playlist_entry(2, 12, 1)
            .playlist_entry(2, 10, 2)
            .playlist_entry(3, 11, 1)
            .playlist_entry(3, 99, 2);
        b.history(1, "HISTORY 001")
            .history_entry(1, 11, 1)
            .history_entry(1, 10, 2);
        Database::parse(&b.build()).unwrap()
    }

    #[test]
    fn database_becomes_a_browsable_library() {
        let library = library_from_database(&sample_database(), "player 2 USB");
        assert_eq!(library.tracks.len(), 3);
        let angel = &library.tracks[library.by_id["10"]];
        assert_eq!(
            (
                angel.title.as_str(),
                angel.artist.as_str(),
                angel.album.as_str()
            ),
            ("Concrete Angel", "Gareth Emery", "Drive")
        );
        assert_eq!(
            (
                angel.genre.as_str(),
                angel.label.as_str(),
                angel.key.as_str()
            ),
            ("Trance", "Garuda", "8A")
        );
        assert_eq!(
            (
                angel.bpm_x100,
                angel.length,
                angel.rating,
                angel.color,
                angel.year
            ),
            (13_000, 310, 4, 1, 2012)
        );
        assert_eq!(
            (angel.file_type.as_str(), angel.location.as_str()),
            ("FLAC", "/Contents/Concrete Angel.flac")
        );
        assert!(angel.analyzed);
        assert!(
            angel.search_text.contains("gareth emery"),
            "tracks are indexed for searching"
        );

        let p = &library.playlists;
        assert_eq!(
            p.roots
                .iter()
                .map(|&r| p.nodes[r].name.as_str())
                .collect::<Vec<_>>(),
            vec!["Gigs", "Warmup"]
        );
        let gigs = &p.nodes[p.roots[0]];
        assert!(gigs.is_folder());
        assert_eq!(
            gigs.children
                .iter()
                .map(|&c| p.nodes[c].name.as_str())
                .collect::<Vec<_>>(),
            vec!["Berlin", "Empty"]
        );
        let berlin = &p.nodes[gigs.children[0]];
        let titles = |entries: &[usize]| {
            entries
                .iter()
                .map(|&t| library.tracks[t].title.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            titles(&berlin.entries),
            vec!["Save Me", "Concrete Angel"],
            "playlist order is kept"
        );
        assert_eq!(
            titles(&p.nodes[p.roots[1]].entries),
            vec!["Lights & Thunder"],
            "entries for tracks not on the media are skipped"
        );
        assert_eq!(berlin.id, "player 2 USB/playlist/2");

        assert_eq!(library.histories.nodes.len(), 1);
        assert_eq!(
            titles(&library.histories.nodes[0].entries),
            vec!["Lights & Thunder", "Concrete Angel"]
        );
    }

    #[test]
    fn browsing_a_device_library_uses_the_collection_browser() {
        use super::super::browse::{run, Query, Source};
        let library = library_from_database(&sample_database(), "player 2 SD");
        let today = chrono::Local::now().date_naive();
        assert_eq!(run(&library, &Query::default(), today).len(), 3);
        let berlin = library.playlists.find("player 2 SD/playlist/2").unwrap();
        let rows = run(
            &library,
            &Query {
                source: Source::Playlist(berlin),
                ..Query::default()
            },
            today,
        );
        assert_eq!(
            rows.iter()
                .map(|r| library.tracks[r.track].title.as_str())
                .collect::<Vec<_>>(),
            vec!["Save Me", "Concrete Angel"]
        );
        let found = run(
            &library,
            &Query {
                search: "novelli".into(),
                ..Query::default()
            },
            today,
        );
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn menus_become_a_library_of_titles_and_playlists() {
        let track = |id: u32, title: &str, artist: &str| MediaTrack {
            rekordbox_id: id,
            title: title.into(),
            label2: artist.into(),
            sort_value: 0,
            item_type: 0x0704,
        };
        let item = |id: u32, name: &str, is_folder: bool| PlaylistItem {
            id,
            name: name.into(),
            is_folder,
        };
        let listing = MenuListing {
            tracks: vec![
                track(1, "Alpha", "A"),
                track(2, "Beta", "B"),
                track(2, "Beta", "B"),
            ],
            folders: HashMap::from([
                (0, vec![item(5, "Gigs", true), item(6, "Warmup", false)]),
                (5, vec![item(7, "Berlin", false), item(5, "Loop", true)]),
            ]),
            playlists: HashMap::from([(6, vec![2, 1]), (7, vec![1, 42])]),
        };
        let library = library_from_menus(&listing, "player 1 USB");
        assert_eq!(library.tracks.len(), 2, "duplicate listings are merged");
        assert_eq!(library.tracks[library.by_id["2"]].artist, "B");
        let p = &library.playlists;
        assert_eq!(p.roots.len(), 2);
        let gigs = &p.nodes[p.roots[0]];
        assert_eq!(gigs.name, "Gigs");
        assert_eq!(
            gigs.children.len(),
            2,
            "a folder listing itself does not recurse forever"
        );
        assert_eq!(p.nodes[gigs.children[0]].entries, vec![library.by_id["1"]]);
        let warmup = &p.nodes[p.roots[1]];
        assert_eq!(warmup.entries, vec![library.by_id["2"], library.by_id["1"]]);
    }

    #[test]
    fn file_types_come_from_extensions() {
        assert_eq!(file_type("Track.mp3"), "MP3");
        assert_eq!(file_type("a.b.aiff"), "AIFF");
        assert_eq!(file_type("noext"), "");
    }
}
