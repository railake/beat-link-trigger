//! Sharing the rekordbox collection with the players over the network, as
//! rekordbox's LINK export mode does.
//!
//! While Beat Link Trigger is online, [`CollectionShare`] runs beat-link's
//! [`LinkExport`] service with the collection read from `master.db`. Players
//! then list this computer as a LINK source: DJs can browse the collection on
//! them, and the collection page can load any track straight onto a deck
//! without exporting it to USB or SD first. The audio files, analysis (beat
//! grids, waveforms, cues) and artwork are served from where rekordbox keeps
//! them, read-only.
//!
//! rekordbox itself uses the same network ports, so it must be closed (or
//! left in Performance mode without LINK) while the collection is shared here.

use super::model::{Cue, Library, NodeKind, Track, Tree};
use super::BrowserPrefs;
use beat_link::link_export::{Catalog, CatalogCue, CatalogList, CatalogTrack};
use beat_link::{LinkExport, LinkExportError, LinkExportState, ProDjLink};
use chrono::NaiveDate;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

/// How often the supervisor checks whether sharing should start or stop.
const CHECK_EVERY: Duration = Duration::from_millis(500);

/// How sharing is going, for showing beside the collection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareStatus {
    /// Turned off in the collection settings.
    Disabled,
    /// Waiting for Beat Link Trigger to go online.
    Offline,
    /// Reading the collection to share.
    Reading,
    /// Starting, waiting for players, or joining the network.
    Starting(String),
    /// Players can browse the collection and load from it; we are this device.
    Sharing { number: u8, tracks: usize },
    /// Sharing could not start (or stopped); the reason.
    Problem(String),
}

impl ShareStatus {
    pub fn describe(&self) -> String {
        match self {
            ShareStatus::Disabled => "Sharing with players is off".into(),
            ShareStatus::Offline => "Shared with players once Beat Link Trigger is online".into(),
            ShareStatus::Reading => "Reading the collection to share with players…".into(),
            ShareStatus::Starting(what) => what.clone(),
            ShareStatus::Sharing { number, tracks } => {
                format!("Shared with players as LINK device {number} ({tracks} tracks)")
            }
            ShareStatus::Problem(why) => format!("Not shared with players: {why}"),
        }
    }
}

/// The collection shared with the players; see the module documentation.
pub struct CollectionShare {
    link: Arc<ProDjLink>,
    export: Arc<LinkExport>,
    enabled: AtomicBool,
    /// The collection being shared, once read.
    library: Mutex<Option<Arc<Library>>>,
    reading: AtomicBool,
    /// Why sharing last failed to start, until it is tried again.
    problem: Mutex<Option<String>>,
    /// Try to start on the next check (set on going online, enabling, or a retry).
    retry: AtomicBool,
}

impl CollectionShare {
    /// Set up sharing for a link, and start watching for it to come online.
    pub fn new(link: Arc<ProDjLink>) -> Arc<CollectionShare> {
        let export = LinkExport::new(link.device_finder.clone(), link.virtual_cdj.clone());
        link.metadata_finder.set_local_source(Some(export.clone()));
        let share = Arc::new(CollectionShare {
            link,
            export,
            enabled: AtomicBool::new(BrowserPrefs::load().share_with_players),
            library: Mutex::new(None),
            reading: AtomicBool::new(false),
            problem: Mutex::new(None),
            retry: AtomicBool::new(true),
        });
        let weak = Arc::downgrade(&share);
        let spawned = thread::Builder::new()
            .name("Collection sharing".into())
            .spawn(move || supervise(&weak));
        if let Err(e) = spawned {
            log::error!("Unable to start sharing the collection with players: {e}");
        }
        share
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    /// Turn sharing on or off (remembered with the collection settings).
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
        *self.problem.lock() = None;
        self.retry.store(true, Ordering::SeqCst);
        let mut prefs = BrowserPrefs::load();
        if prefs.share_with_players != enabled {
            prefs.share_with_players = enabled;
            if let Err(e) = prefs.store() {
                log::warn!("Unable to save the rekordbox collection settings: {e}");
            }
        }
    }

    /// Try starting again after a problem (for example once rekordbox is closed).
    pub fn retry(&self) {
        if matches!(self.export.state(), LinkExportState::Failed(_)) {
            self.export.stop();
        }
        *self.problem.lock() = None;
        self.retry.store(true, Ordering::SeqCst);
    }

    /// Share this collection from now on (for example after it was read again).
    pub fn set_library(&self, library: Arc<Library>) {
        let catalog = catalog_from(&library);
        log::info!("Sharing {} tracks with players", catalog.track_count());
        self.export.set_catalog(catalog);
        *self.library.lock() = Some(library);
    }

    /// The collection being shared, if it has been read.
    pub fn library(&self) -> Option<Arc<Library>> {
        self.library.lock().clone()
    }

    pub fn status(&self) -> ShareStatus {
        if !self.is_enabled() {
            return ShareStatus::Disabled;
        }
        if let Some(why) = self.problem.lock().clone() {
            return ShareStatus::Problem(why);
        }
        if self.reading.load(Ordering::SeqCst) {
            return ShareStatus::Reading;
        }
        match self.export.state() {
            LinkExportState::Stopped => ShareStatus::Offline,
            LinkExportState::Online { number } => ShareStatus::Sharing {
                number,
                tracks: self.export.catalog().track_count(),
            },
            LinkExportState::Failed(why) => ShareStatus::Problem(why),
            other => ShareStatus::Starting(other.description()),
        }
    }

    /// The device number players know the shared collection by, once it is.
    pub fn device_number(&self) -> Option<u8> {
        self.export.device_number()
    }

    /// Whether a track (by rekordbox id) can be loaded from the shared collection now.
    pub fn can_load(&self, track_id: &str) -> Option<u32> {
        let id = track_id.parse::<u32>().ok()?;
        (self.device_number().is_some() && self.export.catalog().track(id).is_some()).then_some(id)
    }

    /// Tell a deck to load a track from the shared collection.
    pub fn load_track(&self, deck: u8, track_id: u32) -> Result<(), LinkExportError> {
        self.export.load_track(deck, track_id)
    }

    /// One check: start or stop sharing to match the network and the setting.
    fn check(&self) {
        let vcdj = &self.link.virtual_cdj;
        let online = vcdj.is_running() && !vcdj.mode().is_opus();
        if !online || !self.is_enabled() {
            if self.export.is_running() {
                self.export.stop();
            }
            if !online {
                // Try afresh the next time we go online.
                *self.problem.lock() = None;
                self.retry.store(true, Ordering::SeqCst);
            }
            return;
        }
        if self.export.is_running() || !self.retry.swap(false, Ordering::SeqCst) {
            return;
        }
        if self.library().is_none() {
            if let Err(why) = self.read_library() {
                log::warn!("Not sharing the collection with players: {why}");
                *self.problem.lock() = Some(why);
                return;
            }
        }
        match self.export.start() {
            Ok(()) => *self.problem.lock() = None,
            Err(e) => {
                log::warn!("Unable to share the collection with players: {e}");
                *self.problem.lock() = Some(e.to_string());
            }
        }
    }

    /// Read the collection rekordbox uses (or the one chosen on the collection page).
    fn read_library(&self) -> Result<(), String> {
        let prefs = BrowserPrefs::load();
        let path = prefs
            .database_path()
            .ok_or("there is no rekordbox collection on this computer")?;
        self.reading.store(true, Ordering::SeqCst);
        let result = super::load_library(&path, super::load_key().as_deref());
        self.reading.store(false, Ordering::SeqCst);
        let library = result.map_err(|e| format!("unable to read the collection: {e}"))?;
        // The collection page may have read it meanwhile; keep the newer one.
        if self.library().is_none() {
            self.set_library(Arc::new(library));
        }
        Ok(())
    }
}

fn supervise(share: &Weak<CollectionShare>) {
    while let Some(share) = share.upgrade() {
        share.check();
        drop(share);
        thread::sleep(CHECK_EVERY);
    }
}

impl Drop for CollectionShare {
    fn drop(&mut self) {
        self.link.metadata_finder.set_local_source(None);
        self.export.stop();
    }
}

// ------------------------------------------------------------------ the catalog

/// The catalog players browse, built from a collection. Tracks whose rekordbox
/// ids do not fit the protocol's 32 bits, and tracks that are not files on this
/// computer (streaming services), are left out.
pub fn catalog_from(library: &Library) -> Catalog {
    let share = share_folder(&library.source);
    let tracks: Vec<CatalogTrack> = library
        .tracks
        .iter()
        .filter_map(|t| catalog_track(t, share.as_deref()))
        .collect();
    let skipped = library.tracks.len() - tracks.len();
    if skipped > 0 {
        log::info!("{skipped} collection tracks are not files on this computer (or have unusable ids) and are not shared");
    }
    let today = chrono::Local::now().date_naive();
    Catalog::new(
        tracks,
        lists(&library.playlists, library, today),
        lists(&library.histories, library, today),
    )
}

/// rekordbox keeps analysis and artwork in the `share` folder beside `master.db`.
fn share_folder(database: &Path) -> Option<PathBuf> {
    database.parent().map(|folder| folder.join("share"))
}

fn shared_id(track: &Track) -> Option<u32> {
    track.id.parse::<u32>().ok().filter(|&id| id != 0)
}

fn catalog_track(t: &Track, share: Option<&Path>) -> Option<CatalogTrack> {
    let id = shared_id(t)?;
    let path = PathBuf::from(&t.location);
    if !path.is_absolute() {
        return None;
    }
    // Players trust Track Info's size when reading over NFS; advertise the
    // bytes on disk so a stale database size cannot truncate the stream
    // (that mismatch is a known cause of emergency loops on CDJs).
    let file_size = match std::fs::metadata(&path) {
        Ok(meta) => {
            let on_disk = meta.len();
            if on_disk != t.file_size {
                log::debug!(
                    "Track {} “{}”: database size {db} ≠ file {on_disk}; sharing the file size",
                    t.id,
                    t.title,
                    db = t.file_size,
                );
            }
            on_disk
        }
        Err(_) => t.file_size,
    };
    Some(CatalogTrack {
        id,
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        genre: t.genre.clone(),
        label: t.label.clone(),
        remixer: t.remixer.clone(),
        original_artist: t.original_artist.clone(),
        comment: t.comments.clone(),
        key: t.key.clone(),
        bpm_x100: t.bpm_x100,
        duration_s: t.length,
        rating: u32::from(t.rating),
        color: u32::from(t.color),
        year: t.year,
        bitrate: t.bitrate,
        date_added: t.date_added.clone(),
        file_type: t.file_type_code,
        file_size,
        path,
        analysis: in_share(share, &t.analysis_path),
        artwork: in_share(share, &t.artwork_path),
        cues: t.cues.iter().map(catalog_cue).collect(),
    })
}

/// A path rekordbox stores relative to its share folder (`/PIONEER/…`).
fn in_share(share: Option<&Path>, relative: &str) -> Option<PathBuf> {
    let relative = relative.trim().trim_start_matches(['/', '\\']);
    if relative.is_empty() {
        return None;
    }
    Some(share?.join(relative))
}

fn catalog_cue(cue: &Cue) -> CatalogCue {
    CatalogCue {
        hot_cue: cue.hot_cue.map_or(0, |n| n.saturating_add(1)),
        start_ms: cue.start_ms,
        end_ms: cue.end_ms,
        comment: cue.comment.clone(),
        color: cue.color_index.unwrap_or(0),
    }
}

/// A playlist or history tree as lists, in rekordbox's order (each folder's
/// children follow it). Intelligent playlists are listed with the tracks their
/// rules choose today.
fn lists(tree: &Tree, library: &Library, today: NaiveDate) -> Vec<CatalogList> {
    let id_of = |index: usize| u32::try_from(index + 1).unwrap_or(u32::MAX);
    let parent_of: HashMap<usize, usize> = tree
        .nodes
        .iter()
        .enumerate()
        .flat_map(|(p, n)| n.children.iter().map(move |&c| (c, p)))
        .collect();
    let mut order = Vec::with_capacity(tree.nodes.len());
    let mut stack: Vec<usize> = tree.roots.iter().rev().copied().collect();
    while let Some(index) = stack.pop() {
        if order.contains(&index) || index >= tree.nodes.len() {
            continue;
        }
        order.push(index);
        stack.extend(tree.nodes[index].children.iter().rev());
    }
    order
        .into_iter()
        .map(|index| {
            let node = &tree.nodes[index];
            let tracks = match &node.kind {
                NodeKind::Folder => Vec::new(),
                NodeKind::List => node
                    .entries
                    .iter()
                    .filter_map(|&e| library.tracks.get(e).and_then(shared_id))
                    .collect(),
                NodeKind::Smart(rules) => library
                    .tracks
                    .iter()
                    .filter(|t| rules.matches(t, today))
                    .filter_map(shared_id)
                    .collect(),
            };
            CatalogList {
                id: id_of(index),
                name: node.name.clone(),
                parent: parent_of.get(&index).map_or(0, |&p| id_of(p)),
                folder: node.is_folder(),
                tracks,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rekordbox::model::Node;

    fn track(id: &str, title: &str, location: &str) -> Track {
        Track {
            id: id.into(),
            title: title.into(),
            location: location.into(),
            ..Default::default()
        }
    }

    fn node(name: &str, kind: NodeKind, children: Vec<usize>, entries: Vec<usize>) -> Node {
        Node {
            id: name.into(),
            name: name.into(),
            kind,
            children,
            entries,
        }
    }

    fn library() -> Library {
        let mut raptor = track("214598829", "Raptor", "/Music/Raptor.aiff");
        raptor.analysis_path = "/PIONEER/USBANLZ/1a2/b3c4/ANLZ0000.DAT".into();
        raptor.artwork_path = "/PIONEER/Artwork/00001/a1.jpg".into();
        raptor.file_type_code = 12;
        raptor.cues = vec![
            Cue {
                hot_cue: None,
                start_ms: 500,
                end_ms: None,
                comment: String::new(),
                color_index: None,
            },
            Cue {
                hot_cue: Some(3),
                start_ms: 1000,
                end_ms: Some(2000),
                comment: "Drop".into(),
                color_index: Some(21),
            },
        ];
        let mut library = Library {
            tracks: vec![
                raptor,
                track("572446", "Cold Ghost", "/Music/Cold Ghost.aiff"),
                track("99999999999", "Too Big", "/Music/Big.mp3"),
                track("12", "Streamed", "soundcloud:tracks:12"),
            ],
            playlists: Tree {
                nodes: vec![
                    node("Gigs", NodeKind::Folder, vec![2], vec![]),
                    node("Loose", NodeKind::List, vec![], vec![1]),
                    node("Berlin", NodeKind::List, vec![], vec![1, 0, 2]),
                ],
                roots: vec![0, 1],
            },
            source: PathBuf::from("/Users/dj/Library/Pioneer/rekordbox/master.db"),
            ..Default::default()
        };
        library.index();
        library
    }

    #[test]
    fn tracks_point_at_their_files_analysis_and_artwork() {
        let catalog = catalog_from(&library());
        assert_eq!(
            catalog.track_count(),
            2,
            "unusable ids and streamed tracks are left out"
        );
        let raptor = catalog.track(214_598_829).unwrap();
        assert_eq!(raptor.path, PathBuf::from("/Music/Raptor.aiff"));
        assert_eq!(
            raptor.analysis.as_deref(),
            Some(Path::new(
                "/Users/dj/Library/Pioneer/rekordbox/share/PIONEER/USBANLZ/1a2/b3c4/ANLZ0000.DAT"
            ))
        );
        assert_eq!(
            raptor.artwork.as_deref(),
            Some(Path::new(
                "/Users/dj/Library/Pioneer/rekordbox/share/PIONEER/Artwork/00001/a1.jpg"
            ))
        );
        assert_eq!(raptor.file_type, 12);
        assert_eq!(catalog.track(572_446).unwrap().analysis, None);
    }

    #[test]
    fn hot_cues_are_numbered_from_one_and_memory_cues_zero() {
        let catalog = catalog_from(&library());
        let cues = &catalog.track(214_598_829).unwrap().cues;
        assert_eq!((cues[0].hot_cue, cues[0].color), (0, 0));
        assert_eq!(
            (cues[1].hot_cue, cues[1].end_ms, cues[1].color),
            (4, Some(2000), 21)
        );
    }

    #[test]
    fn playlists_keep_folders_order_and_shareable_tracks() {
        let lists = lists(
            &library().playlists,
            &library(),
            chrono::Local::now().date_naive(),
        );
        let names: Vec<&str> = lists.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Gigs", "Berlin", "Loose"],
            "each folder's children follow it"
        );
        assert!(lists[0].folder);
        assert_eq!(lists[1].parent, lists[0].id);
        assert_eq!(lists[2].parent, 0);
        assert_eq!(
            lists[1].tracks,
            vec![572_446, 214_598_829],
            "the unusable id is skipped"
        );
    }
}
