//! The collection a Link Export source offers: tracks, playlists and
//! histories, with the indexes the players' browse menus need.
//!
//! The application builds a [`Catalog`] from wherever its library lives (BLT
//! reads rekordbox's `master.db`) and hands it to the
//! [`LinkExport`](super::LinkExport) service, which shares it read-only.

use super::packets::DisplaySettings;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One track in the collection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogTrack {
    /// rekordbox's `djmdContent.ID`, which players use to load the track.
    pub id: u32,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub label: String,
    pub remixer: String,
    pub original_artist: String,
    pub comment: String,
    /// The key as rekordbox names it (`Am`, `F#`, `8A`…), or empty.
    pub key: String,
    pub bpm_x100: u32,
    pub duration_s: u32,
    /// Stars, 0 to 5.
    pub rating: u32,
    /// rekordbox's colour label, 0 for none or 1 (pink) to 8 (purple).
    pub color: u32,
    pub year: u32,
    pub bitrate: u32,
    /// When the track was added, `YYYY-MM-DD`.
    pub date_added: String,
    /// rekordbox's file type code (1 MP3, 4 M4A, 5 FLAC, 11 WAV, 12 AIFF).
    pub file_type: u32,
    pub file_size: u64,
    /// The audio file, as an absolute path on this computer.
    pub path: PathBuf,
    /// The track's analysis (`ANLZ0000.DAT`); the `.EXT` and `.2EX` files
    /// beside it are found from this.
    pub analysis: Option<PathBuf>,
    /// The track's artwork as rekordbox stored it (the full-size file; the
    /// `_s` and `_m` variants beside it are preferred when present).
    pub artwork: Option<PathBuf>,
    pub cues: Vec<CatalogCue>,
}

/// A cue point or loop.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogCue {
    /// 0 for a memory cue, or 1 (A) to 16 (P) for a hot cue.
    pub hot_cue: u8,
    pub start_ms: u32,
    /// The end of a loop.
    pub end_ms: Option<u32>,
    pub comment: String,
    /// rekordbox's colour code (0 for the slot's default).
    pub color: u8,
}

/// A playlist, a playlist folder, or a history list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogList {
    /// Unique among lists of its kind; never 0.
    pub id: u32,
    pub name: String,
    /// The folder holding it, 0 at the top.
    pub parent: u32,
    pub folder: bool,
    /// Track IDs in playing order.
    pub tracks: Vec<u32>,
}

/// How a track list is ordered, as players number the choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Default,
    Alphabet,
    Artist,
    Album,
    Bpm,
    Rating,
    Key,
}

impl Sort {
    pub const OFFERED: [Sort; 7] = [
        Sort::Default,
        Sort::Alphabet,
        Sort::Artist,
        Sort::Album,
        Sort::Bpm,
        Sort::Rating,
        Sort::Key,
    ];

    pub fn from_id(id: u32) -> Sort {
        match id {
            1 => Sort::Alphabet,
            2 => Sort::Artist,
            3 => Sort::Album,
            4 => Sort::Bpm,
            5 => Sort::Rating,
            0x0c => Sort::Key,
            _ => Sort::Default,
        }
    }

    pub fn id(self) -> u32 {
        match self {
            Sort::Default => 0,
            Sort::Alphabet => 1,
            Sort::Artist => 2,
            Sort::Album => 3,
            Sort::Bpm => 4,
            Sort::Rating => 5,
            Sort::Key => 0x0c,
        }
    }
}

/// The 24 keys as players number them (1 to 24), round the Camelot wheel:
/// 1A, 1B, 2A, 2B…
pub const KEY_NAMES: [&str; 24] = [
    "Abm", "B", "Ebm", "F#", "Bbm", "Db", "Fm", "Ab", "Cm", "Eb", "Gm", "Bb", "Dm", "F", "Am", "C",
    "Em", "G", "Bm", "D", "F#m", "A", "Dbm", "E",
];

/// The player key number for a key name, accepting enharmonic spellings and
/// Camelot notation; 0 when it is not a key we know.
pub fn key_number(name: &str) -> u32 {
    let name = name.trim();
    if name.is_empty() {
        return 0;
    }
    if let Some(n) = camelot_number(name) {
        return n;
    }
    let (root, minor) = match name.strip_suffix('m') {
        Some(root) => (root, true),
        None => (name.strip_suffix(" major").unwrap_or(name), false),
    };
    let canonical = match root {
        "G#" => "Ab",
        "D#" => "Eb",
        "A#" => "Bb",
        "C#" => "Db",
        "Gb" => "F#",
        "Cb" => "B",
        other => other,
    };
    let full = if minor {
        format!("{canonical}m")
    } else {
        canonical.to_owned()
    };
    KEY_NAMES
        .iter()
        .position(|k| *k == full)
        .map_or(0, |i| i as u32 + 1)
}

fn camelot_number(name: &str) -> Option<u32> {
    // Split before the last character, not the last byte: key names such as
    // "B♭" end in a multi-byte character, where a byte split panics.
    let (last, _) = name.char_indices().last()?;
    let (hour, letter) = name.split_at(last);
    let hour: u32 = hour.parse().ok().filter(|h| (1..=12).contains(h))?;
    let offset = match letter {
        "A" | "a" => 1,
        "B" | "b" => 2,
        _ => return None,
    };
    Some((hour - 1) * 2 + offset)
}

/// The keys within `distance` steps of `key` on the wheel: itself; then its
/// relative major or minor; then its neighbours either side.
pub fn related_keys(key: u32, distance: u32) -> Vec<u32> {
    if !(1..=24).contains(&key) {
        return Vec::new();
    }
    let hour = (key - 1) / 2;
    let minor = (key - 1) % 2 == 0;
    let at = |hour: u32, minor: bool| (hour % 12) * 2 + u32::from(!minor) + 1;
    let mut out = vec![key];
    if distance >= 1 {
        out.push(at(hour, !minor));
    }
    if distance >= 2 {
        out.push(at(hour + 11, minor));
        out.push(at(hour + 1, minor));
    }
    out
}

/// The name players show for a key number.
pub fn key_name(key: u32) -> &'static str {
    key.checked_sub(1)
        .and_then(|i| KEY_NAMES.get(i as usize))
        .copied()
        .unwrap_or("")
}

/// Names given IDs, in alphabetical order (IDs are positions plus one).
#[derive(Debug, Clone, Default)]
struct Names {
    names: Vec<String>,
    ids: HashMap<String, u32>,
}

impl Names {
    fn from<'a>(all: impl Iterator<Item = &'a str>) -> Names {
        let mut names: Vec<String> = all
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        let ids = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), i as u32 + 1))
            .collect();
        Names { names, ids }
    }

    fn id(&self, name: &str) -> u32 {
        self.ids.get(name).copied().unwrap_or(0)
    }

    fn name(&self, id: u32) -> &str {
        id.checked_sub(1)
            .and_then(|i| self.names.get(i as usize))
            .map_or("", String::as_str)
    }

    fn all(&self) -> impl Iterator<Item = (u32, &str)> {
        self.names
            .iter()
            .enumerate()
            .map(|(i, n)| (i as u32 + 1, n.as_str()))
    }
}

/// The IDs a track's names were given in this catalog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackIds {
    pub artist: u32,
    pub album: u32,
    pub genre: u32,
    pub label: u32,
    pub key: u32,
}

/// A snapshot of the collection, indexed for browsing.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    tracks: Vec<CatalogTrack>,
    ids: Vec<TrackIds>,
    by_id: HashMap<u32, usize>,
    playlists: Vec<CatalogList>,
    histories: Vec<CatalogList>,
    artists: Names,
    albums: Names,
    genres: Names,
    labels: Names,
    paths: HashSet<PathBuf>,
    /// How players should draw our waveforms and keys.
    pub settings: DisplaySettings,
    /// The name players show for this computer.
    pub computer_name: String,
}

impl Catalog {
    pub fn new(
        tracks: Vec<CatalogTrack>,
        playlists: Vec<CatalogList>,
        histories: Vec<CatalogList>,
    ) -> Catalog {
        let tracks: Vec<CatalogTrack> = tracks.into_iter().filter(|t| t.id != 0).collect();
        let artists = Names::from(tracks.iter().map(|t| t.artist.as_str()));
        let albums = Names::from(tracks.iter().map(|t| t.album.as_str()));
        let genres = Names::from(tracks.iter().map(|t| t.genre.as_str()));
        let labels = Names::from(tracks.iter().map(|t| t.label.as_str()));
        let ids = tracks
            .iter()
            .map(|t| TrackIds {
                artist: artists.id(&t.artist),
                album: albums.id(&t.album),
                genre: genres.id(&t.genre),
                label: labels.id(&t.label),
                key: key_number(&t.key),
            })
            .collect();
        let by_id = tracks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
        let paths = tracks.iter().map(|t| t.path.clone()).collect();
        Catalog {
            tracks,
            ids,
            by_id,
            playlists,
            histories,
            artists,
            albums,
            genres,
            labels,
            paths,
            settings: DisplaySettings::default(),
            computer_name: String::new(),
        }
    }

    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }

    pub fn playlist_count(&self) -> usize {
        self.playlists.iter().filter(|p| !p.folder).count()
    }

    pub fn track(&self, id: u32) -> Option<&CatalogTrack> {
        self.by_id.get(&id).map(|&i| &self.tracks[i])
    }

    pub fn ids(&self, id: u32) -> TrackIds {
        self.by_id
            .get(&id)
            .map(|&i| self.ids[i])
            .unwrap_or_default()
    }

    /// Whether a file is one of the collection's tracks (the only files we serve).
    pub fn serves_file(&self, path: &Path) -> bool {
        self.paths.contains(path)
    }

    /// Every track file, for building the NFS tree.
    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.tracks.iter().map(|t| t.path.as_path())
    }

    pub fn artists(&self) -> Vec<(u32, String)> {
        self.artists
            .all()
            .map(|(id, n)| (id, n.to_owned()))
            .collect()
    }

    pub fn albums(&self) -> Vec<(u32, String)> {
        self.albums
            .all()
            .map(|(id, n)| (id, n.to_owned()))
            .collect()
    }

    pub fn genre_name(&self, id: u32) -> &str {
        self.genres.name(id)
    }

    pub fn label_name(&self, id: u32) -> &str {
        self.labels.name(id)
    }

    /// The albums an artist's tracks are on, alphabetically.
    pub fn albums_of_artist(&self, artist: u32) -> Vec<(u32, String)> {
        let ids: HashSet<u32> = self
            .ids
            .iter()
            .filter(|i| i.artist == artist && i.album != 0)
            .map(|i| i.album)
            .collect();
        let mut out: Vec<(u32, String)> = ids
            .into_iter()
            .map(|id| (id, self.albums.name(id).to_owned()))
            .collect();
        out.sort_by_key(|(_, n)| n.to_lowercase());
        out
    }

    /// The IDs of the tracks matching `keep`, sorted.
    pub fn tracks_where(
        &self,
        sort: Sort,
        keep: impl Fn(&CatalogTrack, &TrackIds) -> bool,
    ) -> Vec<u32> {
        let mut found: Vec<usize> = (0..self.tracks.len())
            .filter(|&i| keep(&self.tracks[i], &self.ids[i]))
            .collect();
        self.sort_indexes(&mut found, sort);
        found.into_iter().map(|i| self.tracks[i].id).collect()
    }

    fn sort_indexes(&self, indexes: &mut [usize], sort: Sort) {
        let title = |i: &usize| self.tracks[*i].title.to_lowercase();
        match sort {
            Sort::Default | Sort::Alphabet => indexes.sort_by_cached_key(title),
            Sort::Artist => {
                indexes.sort_by_cached_key(|i| (self.tracks[*i].artist.to_lowercase(), title(i)))
            }
            Sort::Album => {
                indexes.sort_by_cached_key(|i| (self.tracks[*i].album.to_lowercase(), title(i)))
            }
            Sort::Bpm => indexes.sort_by_cached_key(|i| (self.tracks[*i].bpm_x100, title(i))),
            Sort::Rating => indexes
                .sort_by_cached_key(|i| (std::cmp::Reverse(self.tracks[*i].rating), title(i))),
            Sort::Key => indexes.sort_by_cached_key(|i| (self.ids[*i].key, title(i))),
        }
    }

    /// Tracks whose title, artist, album or comment contains `text`.
    pub fn search(&self, text: &str, sort: Sort) -> Vec<u32> {
        let needle = text.trim().to_lowercase();
        if needle.is_empty() {
            return self.tracks_where(sort, |_, _| true);
        }
        self.tracks_where(sort, |t, _| {
            [&t.title, &t.artist, &t.album, &t.comment]
                .iter()
                .any(|f| f.to_lowercase().contains(&needle))
        })
    }

    /// A list's tracks in playing order, or sorted when another order is asked for.
    pub fn list_tracks(&self, list: &CatalogList, sort: Sort) -> Vec<u32> {
        let present: Vec<u32> = list
            .tracks
            .iter()
            .copied()
            .filter(|id| self.by_id.contains_key(id))
            .collect();
        if sort == Sort::Default {
            return present;
        }
        let mut indexes: Vec<usize> = present.iter().map(|id| self.by_id[id]).collect();
        self.sort_indexes(&mut indexes, sort);
        indexes.into_iter().map(|i| self.tracks[i].id).collect()
    }

    pub fn playlist(&self, id: u32) -> Option<&CatalogList> {
        self.playlists.iter().find(|p| p.id == id)
    }

    /// The playlists and folders directly inside a folder (0 for the top).
    pub fn playlist_children(&self, folder: u32) -> Vec<&CatalogList> {
        self.playlists
            .iter()
            .filter(|p| p.parent == folder)
            .collect()
    }

    pub fn histories(&self) -> Vec<&CatalogList> {
        self.histories.iter().filter(|h| !h.folder).collect()
    }

    pub fn history(&self, id: u32) -> Option<&CatalogList> {
        self.histories.iter().find(|h| h.id == id && !h.folder)
    }

    /// Track counts by key number, for knowing which keys to list.
    pub fn key_counts(&self) -> BTreeMap<u32, usize> {
        let mut out = BTreeMap::new();
        for ids in &self.ids {
            if ids.key != 0 {
                *out.entry(ids.key).or_insert(0) += 1;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: u32, title: &str, artist: &str, album: &str, key: &str) -> CatalogTrack {
        CatalogTrack {
            id,
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            key: key.into(),
            path: PathBuf::from(format!("/Music/{title}.mp3")),
            ..CatalogTrack::default()
        }
    }

    #[test]
    fn keys_are_numbered_round_the_wheel() {
        assert_eq!(key_number("Abm"), 1);
        assert_eq!(key_number("G#m"), 1);
        assert_eq!(key_number("1A"), 1);
        assert_eq!(key_number("8A"), 15);
        assert_eq!(key_number("Am"), 15);
        assert_eq!(key_number("8B"), 16);
        assert_eq!(key_number("C"), 16);
        assert_eq!(key_number("Db"), 6);
        assert_eq!(key_number("C#"), 6);
        assert_eq!(key_number("12B"), 24);
        assert_eq!(key_number(""), 0);
        assert_eq!(key_number("nonsense"), 0);
        assert_eq!(key_name(15), "Am");
    }

    #[test]
    fn keys_ending_in_a_multibyte_character_do_not_panic() {
        assert_eq!(key_number("B\u{266d}"), 0);
        assert_eq!(key_number("F\u{266f}"), 0);
        assert_eq!(key_number("\u{e9}"), 0);
        let catalog = Catalog::new(vec![track(1, "T", "A", "B", "E\u{266d}")], vec![], vec![]);
        assert_eq!(catalog.ids(1).key, 0);
    }

    #[test]
    fn related_keys_follow_the_wheel() {
        assert_eq!(related_keys(15, 0), vec![15]);
        assert_eq!(related_keys(15, 1), vec![15, 16]);
        assert_eq!(related_keys(15, 2), vec![15, 16, 13, 17]);
        assert_eq!(related_keys(1, 2), vec![1, 2, 23, 3]);
    }

    #[test]
    fn names_get_alphabetical_ids_and_tracks_filter_and_sort() {
        let catalog = Catalog::new(
            vec![
                track(10, "Zeta", "Bob", "Second", "Am"),
                track(11, "Alpha", "alice", "First", "C"),
                track(12, "Mid", "Bob", "First", ""),
            ],
            vec![CatalogList {
                id: 1,
                name: "Set".into(),
                parent: 0,
                folder: false,
                tracks: vec![12, 10, 99],
            }],
            Vec::new(),
        );
        assert_eq!(
            catalog.artists(),
            vec![(1, "alice".to_owned()), (2, "Bob".to_owned())]
        );
        assert_eq!(catalog.ids(10).artist, 2);
        assert_eq!(catalog.ids(10).key, 15);
        assert_eq!(
            catalog.albums_of_artist(2),
            vec![(1, "First".to_owned()), (2, "Second".to_owned())]
        );
        assert_eq!(
            catalog.tracks_where(Sort::Alphabet, |_, i| i.artist == 2),
            vec![12, 10]
        );
        assert_eq!(catalog.search("ALP", Sort::Default), vec![11]);
        let list = catalog.playlist(1).unwrap();
        assert_eq!(catalog.list_tracks(list, Sort::Default), vec![12, 10]);
        assert_eq!(catalog.list_tracks(list, Sort::Alphabet), vec![12, 10]);
        assert!(catalog.serves_file(Path::new("/Music/Mid.mp3")));
        assert!(!catalog.serves_file(Path::new("/etc/passwd")));
        assert_eq!(catalog.playlist_count(), 1);
    }
}
