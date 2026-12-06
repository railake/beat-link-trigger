//! The contents of a rekordbox collection, as read from its database: tracks with
//! all the information rekordbox shows in its browser, and the playlist, history,
//! hot cue bank, sampler, My Tag and related-track trees that organize them.

use super::smart::SmartList;
use std::collections::HashMap;
use std::path::PathBuf;

/// The eight track colors, in rekordbox's order (color ids 1-8).
pub const COLOR_NAMES: [&str; 8] = [
    "Pink", "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple",
];

/// The RGB values rekordbox uses for the track colors.
pub const COLOR_RGB: [[u8; 3]; 8] = [
    [0xf8, 0x70, 0xf8],
    [0xf8, 0x30, 0x30],
    [0xf8, 0xa0, 0x30],
    [0xf8, 0xe3, 0x30],
    [0x10, 0xf8, 0x30],
    [0x10, 0xb0, 0xf8],
    [0x30, 0x60, 0xf8],
    [0x90, 0x60, 0xf8],
];

/// A memory cue or hot cue (possibly a loop) stored with a track.
#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    /// `None` for a memory cue, otherwise the hot cue number (0 for A, 1 for B…).
    pub hot_cue: Option<u8>,
    pub start_ms: u32,
    /// Where the loop ends, for loops.
    pub end_ms: Option<u32>,
    pub comment: String,
    /// The index into rekordbox's cue color table, if one was chosen.
    pub color_index: Option<u8>,
}

impl Cue {
    /// rekordbox numbers hot cues A-C as kinds 1-3 and D onward from 5.
    pub fn hot_cue_from_kind(kind: i64) -> Option<u8> {
        match kind {
            1..=3 => Some((kind - 1) as u8),
            5..=20 => Some((kind - 2) as u8),
            _ => None,
        }
    }

    /// The letter rekordbox shows for a hot cue (A, B, …), or "Memory".
    pub fn label(&self) -> String {
        match self.hot_cue {
            Some(n) => char::from(b'A' + n.min(25)).to_string(),
            None => "Memory".into(),
        }
    }
}

/// One track in the collection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Track {
    /// rekordbox's id for the track (`djmdContent.ID`).
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub genre: String,
    pub label: String,
    pub remixer: String,
    pub original_artist: String,
    pub composer: String,
    pub lyricist: String,
    /// What rekordbox calls the "Mix Name" (stored as the subtitle).
    pub mix_name: String,
    pub comments: String,
    pub key: String,
    pub key_id: String,
    /// Tempo in hundredths of a BPM.
    pub bpm_x100: u32,
    /// Length in seconds.
    pub length: u32,
    /// Stars, 0-5.
    pub rating: u8,
    /// Color 1-8 (see [`COLOR_NAMES`]), 0 for none.
    pub color: u8,
    /// The date the track was added to the collection (`YYYY-MM-DD`).
    pub date_added: String,
    /// The date of the file (`YYYY-MM-DD`).
    pub date_created: String,
    pub release_date: String,
    pub year: u32,
    pub play_count: u32,
    pub bitrate: u32,
    pub sample_rate: u32,
    pub bit_depth: u32,
    pub file_type: String,
    /// rekordbox's code for the file type (1 MP3, 4 M4A, 5 FLAC, 11 WAV, 12 AIFF).
    pub file_type_code: u32,
    pub file_name: String,
    /// The full path of the audio file.
    pub location: String,
    /// The track's analysis file (`…/ANLZ0000.DAT`), relative to rekordbox's
    /// `share` folder next to the database; empty if it has not been analyzed.
    pub analysis_path: String,
    /// The track's artwork, relative to rekordbox's `share` folder; empty if none.
    pub artwork_path: String,
    pub file_size: u64,
    pub track_number: u32,
    pub disc_number: u32,
    pub isrc: String,
    /// Whether rekordbox has analyzed the track.
    pub analyzed: bool,
    /// The ids of the My Tags assigned to the track.
    pub my_tags: Vec<String>,
    pub cues: Vec<Cue>,
    /// Lowercased text searched by the browser's search field.
    pub search_text: String,
}

impl Track {
    pub fn bpm(&self) -> f64 {
        f64::from(self.bpm_x100) / 100.0
    }

    pub fn hot_cue_count(&self) -> usize {
        self.cues.iter().filter(|c| c.hot_cue.is_some()).count()
    }

    pub fn memory_cue_count(&self) -> usize {
        self.cues.iter().filter(|c| c.hot_cue.is_none()).count()
    }

    /// Build the text the search field looks through.
    pub fn index_search_text(&mut self) {
        let fields = [
            &self.title,
            &self.artist,
            &self.album,
            &self.genre,
            &self.label,
            &self.remixer,
            &self.original_artist,
            &self.composer,
            &self.mix_name,
            &self.comments,
            &self.key,
            &self.file_name,
        ];
        self.search_text = fields
            .iter()
            .map(|f| f.to_lowercase())
            .collect::<Vec<_>>()
            .join("\u{1f}");
    }
}

/// The kinds of node in a playlist-like tree.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    Folder,
    /// A list of tracks in a chosen order.
    List,
    /// An intelligent playlist, whose tracks are chosen by rules.
    Smart(SmartList),
}

/// A folder, list or intelligent playlist.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub kind: NodeKind,
    /// Indexes of child nodes, in rekordbox's order.
    pub children: Vec<usize>,
    /// Indexes into [`Library::tracks`], in list order (empty for folders and
    /// intelligent playlists).
    pub entries: Vec<usize>,
}

impl Node {
    pub fn is_folder(&self) -> bool {
        self.kind == NodeKind::Folder
    }
}

/// A tree of folders and lists (playlists, histories, hot cue bank lists or sampler
/// lists).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tree {
    pub nodes: Vec<Node>,
    /// Indexes of the top-level nodes, in order.
    pub roots: Vec<usize>,
}

impl Tree {
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Find a node by its rekordbox id.
    pub fn find(&self, id: &str) -> Option<usize> {
        self.nodes.iter().position(|n| n.id == id)
    }

    /// The names of the folders leading to a node, and the node itself.
    pub fn path(&self, index: usize) -> Vec<&str> {
        let parent_of: HashMap<usize, usize> = self
            .nodes
            .iter()
            .enumerate()
            .flat_map(|(p, n)| n.children.iter().map(move |&c| (c, p)))
            .collect();
        let mut path = vec![self.nodes[index].name.as_str()];
        let mut at = index;
        while let Some(&p) = parent_of.get(&at) {
            path.push(self.nodes[p].name.as_str());
            at = p;
        }
        path.reverse();
        path
    }
}

/// A My Tag category (rekordbox starts with Genre, Components and Situation).
#[derive(Debug, Clone, PartialEq)]
pub struct TagCategory {
    pub id: String,
    pub name: String,
    pub tags: Vec<MyTag>,
}

/// One My Tag.
#[derive(Debug, Clone, PartialEq)]
pub struct MyTag {
    pub id: String,
    pub name: String,
}

/// A Related Tracks rule set; its criteria are applied to the selected track.
#[derive(Debug, Clone, PartialEq)]
pub struct RelatedRule {
    pub id: String,
    pub name: String,
    pub criteria: serde_json::Value,
}

/// A whole rekordbox collection.
#[derive(Debug, Clone, Default)]
pub struct Library {
    pub tracks: Vec<Track>,
    pub by_id: HashMap<String, usize>,
    pub playlists: Tree,
    pub histories: Tree,
    pub hot_cue_banks: Tree,
    pub samplers: Tree,
    pub tag_categories: Vec<TagCategory>,
    pub related: Vec<RelatedRule>,
    /// The database this was read from.
    pub source: PathBuf,
    /// When it was read.
    pub loaded_at: Option<chrono::DateTime<chrono::Local>>,
}

impl Library {
    /// Index the tracks by id and build their search text. Call after filling in
    /// [`Library::tracks`].
    pub fn index(&mut self) {
        for t in &mut self.tracks {
            t.index_search_text();
        }
        self.by_id = self
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id.clone(), i))
            .collect();
    }

    /// The name of a My Tag, given its id.
    pub fn tag_name(&self, id: &str) -> Option<&str> {
        self.tag_categories
            .iter()
            .flat_map(|c| &c.tags)
            .find(|t| t.id == id)
            .map(|t| t.name.as_str())
    }

    /// The names of a track's My Tags, joined for display.
    pub fn tag_names(&self, track: &Track) -> String {
        track
            .my_tags
            .iter()
            .filter_map(|id| self.tag_name(id))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The distinct keys used by the collection, sorted for display.
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self
            .tracks
            .iter()
            .map(|t| t.key.clone())
            .filter(|k| !k.is_empty())
            .collect();
        keys.sort_by(|a, b| super::keys::compare(a, b));
        keys.dedup();
        keys
    }

    /// Which playlists contain a track (by path), for the track details.
    pub fn playlists_containing(&self, track: usize) -> Vec<String> {
        self.playlists
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.entries.contains(&track))
            .map(|(i, _)| self.playlists.path(i).join(" › "))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_cue_kinds_skip_four() {
        assert_eq!(Cue::hot_cue_from_kind(0), None);
        assert_eq!(Cue::hot_cue_from_kind(1), Some(0));
        assert_eq!(Cue::hot_cue_from_kind(3), Some(2));
        assert_eq!(Cue::hot_cue_from_kind(4), None);
        assert_eq!(Cue::hot_cue_from_kind(5), Some(3));
        assert_eq!(Cue::hot_cue_from_kind(9), Some(7));
        let d = Cue {
            hot_cue: Some(3),
            start_ms: 0,
            end_ms: None,
            comment: String::new(),
            color_index: None,
        };
        assert_eq!(d.label(), "D");
    }

    #[test]
    fn tree_paths_follow_parents() {
        let node = |name: &str, children: Vec<usize>| Node {
            id: name.into(),
            name: name.into(),
            kind: if children.is_empty() {
                NodeKind::List
            } else {
                NodeKind::Folder
            },
            children,
            entries: vec![],
        };
        let tree = Tree {
            nodes: vec![
                node("Gigs", vec![1]),
                node("2026", vec![2]),
                node("Berlin", vec![]),
            ],
            roots: vec![0],
        };
        assert_eq!(tree.path(2), vec!["Gigs", "2026", "Berlin"]);
        assert_eq!(tree.find("Berlin"), Some(2));
    }
}
