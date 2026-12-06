//! What the library browser shows: which tracks a source (the collection, a
//! playlist, a My Tag…) holds, narrowed by the search field and filters, and sorted
//! by any column, as in rekordbox.

use super::keys;
use super::model::{Library, NodeKind, Track, Tree, COLOR_NAMES};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeSet;

/// The columns rekordbox's track browser can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Column {
    /// Position in the playlist or history.
    Number,
    Title,
    Artist,
    Album,
    AlbumArtist,
    Genre,
    Bpm,
    Key,
    Rating,
    Color,
    Time,
    DateAdded,
    DateCreated,
    ReleaseDate,
    Year,
    Comments,
    Label,
    Remixer,
    OriginalArtist,
    Composer,
    Lyricist,
    MixName,
    MyTag,
    Bitrate,
    SampleRate,
    BitDepth,
    FileType,
    FileName,
    Location,
    Size,
    PlayCount,
    TrackNumber,
    DiscNumber,
    Isrc,
    HotCues,
    MemoryCues,
}

impl Column {
    pub const ALL: [Column; 36] = [
        Column::Number,
        Column::Title,
        Column::Artist,
        Column::Album,
        Column::AlbumArtist,
        Column::Genre,
        Column::Bpm,
        Column::Key,
        Column::Rating,
        Column::Color,
        Column::Time,
        Column::DateAdded,
        Column::DateCreated,
        Column::ReleaseDate,
        Column::Year,
        Column::Comments,
        Column::Label,
        Column::Remixer,
        Column::OriginalArtist,
        Column::Composer,
        Column::Lyricist,
        Column::MixName,
        Column::MyTag,
        Column::Bitrate,
        Column::SampleRate,
        Column::BitDepth,
        Column::FileType,
        Column::FileName,
        Column::Location,
        Column::Size,
        Column::PlayCount,
        Column::TrackNumber,
        Column::DiscNumber,
        Column::Isrc,
        Column::HotCues,
        Column::MemoryCues,
    ];

    /// The columns shown until the user picks others (rekordbox's defaults).
    pub const DEFAULT: [Column; 11] = [
        Column::Number,
        Column::Title,
        Column::Artist,
        Column::Album,
        Column::Genre,
        Column::Bpm,
        Column::Key,
        Column::Rating,
        Column::Color,
        Column::Time,
        Column::DateAdded,
    ];

    /// The heading rekordbox uses.
    pub fn title(self) -> &'static str {
        match self {
            Column::Number => "#",
            Column::Title => "Track Title",
            Column::Artist => "Artist",
            Column::Album => "Album",
            Column::AlbumArtist => "Album Artist",
            Column::Genre => "Genre",
            Column::Bpm => "BPM",
            Column::Key => "Key",
            Column::Rating => "Rating",
            Column::Color => "Color",
            Column::Time => "Time",
            Column::DateAdded => "Date Added",
            Column::DateCreated => "Date Created",
            Column::ReleaseDate => "Release Date",
            Column::Year => "Year",
            Column::Comments => "Comments",
            Column::Label => "Label",
            Column::Remixer => "Remixer",
            Column::OriginalArtist => "Original Artist",
            Column::Composer => "Composer",
            Column::Lyricist => "Lyricist",
            Column::MixName => "Mix Name",
            Column::MyTag => "My Tag",
            Column::Bitrate => "Bitrate",
            Column::SampleRate => "Sample Rate",
            Column::BitDepth => "Bit Depth",
            Column::FileType => "Kind",
            Column::FileName => "File Name",
            Column::Location => "Location",
            Column::Size => "Size",
            Column::PlayCount => "DJ Play Count",
            Column::TrackNumber => "Track Number",
            Column::DiscNumber => "Disc Number",
            Column::Isrc => "ISRC",
            Column::HotCues => "Hot Cues",
            Column::MemoryCues => "Memory Cues",
        }
    }

    /// A reasonable starting width for the column, in points.
    pub fn width(self) -> f32 {
        match self {
            Column::Number
            | Column::Year
            | Column::HotCues
            | Column::MemoryCues
            | Column::TrackNumber
            | Column::DiscNumber => 44.0,
            Column::Bpm | Column::Key | Column::Time | Column::FileType | Column::BitDepth => 56.0,
            Column::Rating
            | Column::Color
            | Column::Bitrate
            | Column::SampleRate
            | Column::Size
            | Column::PlayCount => 76.0,
            Column::DateAdded | Column::DateCreated | Column::ReleaseDate | Column::Isrc => 88.0,
            Column::Title | Column::Location => 260.0,
            Column::Artist
            | Column::Album
            | Column::Comments
            | Column::FileName
            | Column::MyTag => 170.0,
            _ => 120.0,
        }
    }

    /// Whether the column holds numbers (and so is right-aligned).
    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            Column::Number
                | Column::Bpm
                | Column::Time
                | Column::Year
                | Column::Bitrate
                | Column::SampleRate
                | Column::BitDepth
                | Column::Size
                | Column::PlayCount
                | Column::TrackNumber
                | Column::DiscNumber
                | Column::HotCues
                | Column::MemoryCues
        )
    }

    /// The text shown in the column for a row.
    pub fn text<'a>(self, library: &'a Library, row: &Row) -> Cow<'a, str> {
        let t = &library.tracks[row.track];
        let blank_zero = |n: u32| {
            if n == 0 {
                Cow::Borrowed("")
            } else {
                Cow::Owned(n.to_string())
            }
        };
        match self {
            Column::Number => Cow::Owned(row.position.to_string()),
            Column::Title => Cow::Borrowed(&t.title),
            Column::Artist => Cow::Borrowed(&t.artist),
            Column::Album => Cow::Borrowed(&t.album),
            Column::AlbumArtist => Cow::Borrowed(&t.album_artist),
            Column::Genre => Cow::Borrowed(&t.genre),
            Column::Bpm if t.bpm_x100 == 0 => Cow::Borrowed(""),
            Column::Bpm => Cow::Owned(format!("{:.2}", t.bpm())),
            Column::Key => Cow::Borrowed(&t.key),
            Column::Rating => Cow::Owned(stars(t.rating)),
            Column::Color => Cow::Borrowed(color_name(t.color)),
            Column::Time => Cow::Owned(format_time(t.length)),
            Column::DateAdded => Cow::Borrowed(&t.date_added),
            Column::DateCreated => Cow::Borrowed(&t.date_created),
            Column::ReleaseDate => Cow::Borrowed(&t.release_date),
            Column::Year => blank_zero(t.year),
            Column::Comments => Cow::Borrowed(&t.comments),
            Column::Label => Cow::Borrowed(&t.label),
            Column::Remixer => Cow::Borrowed(&t.remixer),
            Column::OriginalArtist => Cow::Borrowed(&t.original_artist),
            Column::Composer => Cow::Borrowed(&t.composer),
            Column::Lyricist => Cow::Borrowed(&t.lyricist),
            Column::MixName => Cow::Borrowed(&t.mix_name),
            Column::MyTag => Cow::Owned(library.tag_names(t)),
            Column::Bitrate if t.bitrate == 0 => Cow::Borrowed(""),
            Column::Bitrate => Cow::Owned(format!("{} kbps", t.bitrate)),
            Column::SampleRate if t.sample_rate == 0 => Cow::Borrowed(""),
            Column::SampleRate => {
                Cow::Owned(format!("{:.1} kHz", f64::from(t.sample_rate) / 1000.0))
            }
            Column::BitDepth => blank_zero(t.bit_depth),
            Column::FileType => Cow::Borrowed(&t.file_type),
            Column::FileName => Cow::Borrowed(&t.file_name),
            Column::Location => Cow::Borrowed(&t.location),
            Column::Size => Cow::Owned(format_size(t.file_size)),
            Column::PlayCount => Cow::Owned(t.play_count.to_string()),
            Column::TrackNumber => blank_zero(t.track_number),
            Column::DiscNumber => blank_zero(t.disc_number),
            Column::Isrc => Cow::Borrowed(&t.isrc),
            Column::HotCues => Cow::Owned(t.hot_cue_count().to_string()),
            Column::MemoryCues => Cow::Owned(t.memory_cue_count().to_string()),
        }
    }

    /// Compare two rows for sorting by this column (ascending).
    pub fn compare(self, library: &Library, a: &Row, b: &Row) -> Ordering {
        let (x, y) = (&library.tracks[a.track], &library.tracks[b.track]);
        match self {
            Column::Number => a.position.cmp(&b.position),
            Column::Bpm => x.bpm_x100.cmp(&y.bpm_x100),
            Column::Key => compare_text_with(&x.key, &y.key, keys::compare),
            Column::Rating => x.rating.cmp(&y.rating),
            Column::Color => color_order(x.color).cmp(&color_order(y.color)),
            Column::Time => x.length.cmp(&y.length),
            Column::Year => x.year.cmp(&y.year),
            Column::Bitrate => x.bitrate.cmp(&y.bitrate),
            Column::SampleRate => x.sample_rate.cmp(&y.sample_rate),
            Column::BitDepth => x.bit_depth.cmp(&y.bit_depth),
            Column::Size => x.file_size.cmp(&y.file_size),
            Column::PlayCount => x.play_count.cmp(&y.play_count),
            Column::TrackNumber => x.track_number.cmp(&y.track_number),
            Column::DiscNumber => x.disc_number.cmp(&y.disc_number),
            Column::HotCues => x.hot_cue_count().cmp(&y.hot_cue_count()),
            Column::MemoryCues => x.memory_cue_count().cmp(&y.memory_cue_count()),
            _ => compare_text_with(&self.text(library, a), &self.text(library, b), natural),
        }
    }
}

/// Text order that ignores case and puts empty values last, as rekordbox does.
fn compare_text_with(a: &str, b: &str, order: impl Fn(&str, &str) -> Ordering) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => order(a, b),
    }
}

/// Case-insensitive order in which runs of digits compare as numbers ("Track 2"
/// before "Track 10").
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(c);
                        it.next();
                    }
                    digits
                };
                let (m, n) = (take(&mut x), take(&mut y));
                let (m, n) = (m.trim_start_matches('0'), n.trim_start_matches('0'));
                let order = m.len().cmp(&n.len()).then_with(|| m.cmp(n));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(c), Some(d)) => {
                let order = c.to_lowercase().cmp(d.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                x.next();
                y.next();
            }
        }
    }
}

/// Tracks without a color sort after those with one.
fn color_order(color: u8) -> u8 {
    if color == 0 {
        u8::MAX
    } else {
        color
    }
}

pub fn color_name(color: u8) -> &'static str {
    match color {
        1..=8 => COLOR_NAMES[usize::from(color - 1)],
        _ => "",
    }
}

pub fn stars(rating: u8) -> String {
    let rating = usize::from(rating.min(5));
    format!("{}{}", "★".repeat(rating), "☆".repeat(5 - rating))
}

pub fn format_time(seconds: u32) -> String {
    if seconds == 0 {
        String::new()
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

pub fn format_size(bytes: u64) -> String {
    match bytes {
        0 => String::new(),
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / f64::from(1 << 20)),
        b => format!("{:.0} KB", b as f64 / 1024.0),
    }
}

/// Where the browser's tracks come from: an entry in rekordbox's tree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Source {
    #[default]
    Collection,
    Playlist(usize),
    History(usize),
    HotCueBank(usize),
    Sampler(usize),
    MyTag(String),
    /// A Related Tracks rule applied to a track.
    Related {
        rule: usize,
        seed: usize,
    },
}

impl Source {
    /// Whether the source has its own track order (shown in the # column).
    pub fn is_ordered(&self) -> bool {
        matches!(
            self,
            Source::Playlist(_) | Source::History(_) | Source::HotCueBank(_) | Source::Sampler(_)
        )
    }
}

/// How the selected My Tags combine in the filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TagMatch {
    /// The track must have every selected tag (rekordbox's "AND").
    #[default]
    All,
    /// Any selected tag will do ("OR").
    Any,
}

/// The browser's filter panel.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Filter {
    pub my_tags: BTreeSet<String>,
    pub tag_match: TagMatch,
    /// Only tracks rated at least this many stars.
    pub min_rating: u8,
    /// Only tracks with one of these colors (empty for any).
    pub colors: BTreeSet<u8>,
    pub bpm_min: Option<f64>,
    pub bpm_max: Option<f64>,
    /// Only tracks in one of these keys (empty for any).
    pub keys: BTreeSet<String>,
    /// Only tracks in keys that mix harmonically with this one.
    pub compatible_with: Option<String>,
}

impl Filter {
    pub fn is_active(&self) -> bool {
        *self
            != Filter {
                tag_match: self.tag_match,
                ..Default::default()
            }
    }

    pub fn accepts(&self, t: &Track) -> bool {
        let tags_ok = self.my_tags.is_empty()
            || match self.tag_match {
                TagMatch::All => self.my_tags.iter().all(|tag| t.my_tags.contains(tag)),
                TagMatch::Any => self.my_tags.iter().any(|tag| t.my_tags.contains(tag)),
            };
        let bpm = t.bpm();
        tags_ok
            && t.rating >= self.min_rating
            && (self.colors.is_empty() || self.colors.contains(&t.color))
            && self.bpm_min.map_or(true, |min| bpm >= min)
            && self.bpm_max.map_or(true, |max| bpm <= max)
            && (self.keys.is_empty() || self.keys.iter().any(|k| keys::same(k, &t.key)))
            && self
                .compatible_with
                .as_ref()
                .map_or(true, |k| keys::compatible(k, &t.key))
    }
}

/// Everything that decides what the browser shows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Query {
    pub source: Source,
    pub search: String,
    pub filter: Filter,
    /// The column to sort by and whether ascending; `None` keeps the source's order.
    pub sort: Option<(Column, bool)>,
}

/// A track as listed by the browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub track: usize,
    /// Its 1-based position in the source.
    pub position: usize,
}

fn tree_tracks(
    library: &Library,
    tree: &Tree,
    node: usize,
    today: NaiveDate,
    out: &mut Vec<usize>,
) {
    let Some(n) = tree.nodes.get(node) else {
        return;
    };
    match &n.kind {
        NodeKind::List => out.extend(&n.entries),
        NodeKind::Smart(rules) => out.extend(
            library
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| rules.matches(t, today))
                .map(|(i, _)| i),
        ),
        // A folder shows everything in the lists it contains, once each.
        NodeKind::Folder => {
            let mut inner = Vec::new();
            for &child in &n.children {
                tree_tracks(library, tree, child, today, &mut inner);
            }
            let mut seen = std::collections::HashSet::new();
            out.extend(inner.into_iter().filter(|i| seen.insert(*i)));
        }
    }
}

/// The tracks a source holds, in its own order.
pub fn source_tracks(library: &Library, source: &Source, today: NaiveDate) -> Vec<usize> {
    let mut out = Vec::new();
    match source {
        Source::Collection => out.extend(0..library.tracks.len()),
        Source::Playlist(n) => tree_tracks(library, &library.playlists, *n, today, &mut out),
        Source::History(n) => tree_tracks(library, &library.histories, *n, today, &mut out),
        Source::HotCueBank(n) => tree_tracks(library, &library.hot_cue_banks, *n, today, &mut out),
        Source::Sampler(n) => tree_tracks(library, &library.samplers, *n, today, &mut out),
        Source::MyTag(tag) => out.extend(
            library
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| t.my_tags.contains(tag))
                .map(|(i, _)| i),
        ),
        Source::Related { rule, seed } => {
            if let (Some(rule), Some(_)) = (library.related.get(*rule), library.tracks.get(*seed)) {
                out.extend(super::related::related_tracks(
                    library,
                    &rule.criteria,
                    *seed,
                    today,
                ));
            }
        }
    }
    out
}

/// Whether a track matches every word typed in the search field.
pub fn matches_search(track: &Track, words: &[String]) -> bool {
    words.iter().all(|w| track.search_text.contains(w.as_str()))
}

/// Work out the rows the browser shows for a query.
pub fn run(library: &Library, query: &Query, today: NaiveDate) -> Vec<Row> {
    let words: Vec<String> = query
        .search
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let mut rows: Vec<Row> = source_tracks(library, &query.source, today)
        .into_iter()
        .enumerate()
        .map(|(i, track)| Row {
            track,
            position: i + 1,
        })
        .filter(|r| {
            let t = &library.tracks[r.track];
            matches_search(t, &words) && query.filter.accepts(t)
        })
        .collect();
    if let Some((column, ascending)) = query.sort {
        rows.sort_by(|a, b| {
            let order = column.compare(library, a, b);
            if ascending {
                order
            } else {
                order.reverse()
            }
        });
    }
    rows
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::rekordbox::model::{Node, NodeKind, Tree};
    use crate::rekordbox::smart::SmartList;

    pub(crate) fn sample_library() -> Library {
        let track = |id: &str,
                     title: &str,
                     artist: &str,
                     bpm: u32,
                     key: &str,
                     rating: u8,
                     color: u8,
                     tags: &[&str]| Track {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            genre: "Techno".into(),
            bpm_x100: bpm * 100,
            key: key.into(),
            rating,
            color,
            length: 300,
            date_added: "2026-11-20".into(),
            my_tags: tags.iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        };
        let mut library = Library {
            tracks: vec![
                track("1", "Track 10", "Zed", 150, "8A", 5, 1, &["peak"]),
                track("2", "Track 2", "alpha", 128, "Am", 3, 0, &["peak", "dark"]),
                track("3", "Opener", "", 120, "F#m", 0, 6, &[]),
            ],
            ..Default::default()
        };
        library.playlists = Tree {
            nodes: vec![
                Node {
                    id: "f".into(),
                    name: "Folder".into(),
                    kind: NodeKind::Folder,
                    children: vec![1, 2],
                    entries: vec![],
                },
                Node {
                    id: "p".into(),
                    name: "Set".into(),
                    kind: NodeKind::List,
                    children: vec![],
                    entries: vec![2, 0],
                },
                Node {
                    id: "s".into(),
                    name: "Fast".into(),
                    kind: NodeKind::Smart(SmartList::parse(
                        r#"<NODE LogicalOperator="1"><CONDITION PropertyName="bpm" Operator="3" ValueLeft="14000"/></NODE>"#,
                    )),
                    children: vec![],
                    entries: vec![],
                },
            ],
            roots: vec![0],
        };
        library.index();
        library
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()
    }

    fn titles(library: &Library, rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| library.tracks[r.track].title.clone())
            .collect()
    }

    #[test]
    fn playlists_keep_their_order_until_sorted() {
        let lib = sample_library();
        let mut q = Query {
            source: Source::Playlist(1),
            ..Default::default()
        };
        let rows = run(&lib, &q, today());
        assert_eq!(titles(&lib, &rows), vec!["Opener", "Track 10"]);
        assert_eq!(rows[1].position, 2);
        q.sort = Some((Column::Title, true));
        assert_eq!(
            titles(&lib, &run(&lib, &q, today())),
            vec!["Opener", "Track 10"]
        );
        q.sort = Some((Column::Number, false));
        assert_eq!(
            titles(&lib, &run(&lib, &q, today())),
            vec!["Track 10", "Opener"]
        );
    }

    #[test]
    fn folders_and_smart_playlists() {
        let lib = sample_library();
        let folder = run(
            &lib,
            &Query {
                source: Source::Playlist(0),
                ..Default::default()
            },
            today(),
        );
        assert_eq!(titles(&lib, &folder), vec!["Opener", "Track 10"]);
        let fast = run(
            &lib,
            &Query {
                source: Source::Playlist(2),
                ..Default::default()
            },
            today(),
        );
        assert_eq!(titles(&lib, &fast), vec!["Track 10"]);
    }

    #[test]
    fn natural_text_sort_with_blanks_last() {
        let lib = sample_library();
        let q = Query {
            sort: Some((Column::Title, true)),
            ..Default::default()
        };
        assert_eq!(
            titles(&lib, &run(&lib, &q, today())),
            vec!["Opener", "Track 2", "Track 10"]
        );
        let q = Query {
            sort: Some((Column::Artist, true)),
            ..Default::default()
        };
        assert_eq!(
            titles(&lib, &run(&lib, &q, today())),
            vec!["Track 2", "Track 10", "Opener"]
        );
        let q = Query {
            sort: Some((Column::Bpm, false)),
            ..Default::default()
        };
        assert_eq!(
            titles(&lib, &run(&lib, &q, today())),
            vec!["Track 10", "Track 2", "Opener"]
        );
        // 8A and Am are the same key; F#m is 11A.
        let q = Query {
            sort: Some((Column::Key, true)),
            ..Default::default()
        };
        assert_eq!(
            titles(&lib, &run(&lib, &q, today())),
            vec!["Track 10", "Track 2", "Opener"]
        );
    }

    #[test]
    fn search_matches_every_word() {
        let lib = sample_library();
        let q = Query {
            search: "track ZED".into(),
            ..Default::default()
        };
        assert_eq!(titles(&lib, &run(&lib, &q, today())), vec!["Track 10"]);
        let q = Query {
            search: "techno".into(),
            ..Default::default()
        };
        assert_eq!(run(&lib, &q, today()).len(), 3);
    }

    #[test]
    fn filters_by_tags_rating_color_bpm_and_key() {
        let lib = sample_library();
        let mut f = Filter {
            my_tags: ["peak".to_string(), "dark".to_string()].into(),
            ..Default::default()
        };
        let q = |f: &Filter| {
            titles(
                &lib,
                &run(
                    &lib,
                    &Query {
                        filter: f.clone(),
                        ..Default::default()
                    },
                    today(),
                ),
            )
        };
        assert_eq!(q(&f), vec!["Track 2"]);
        f.tag_match = TagMatch::Any;
        assert_eq!(q(&f), vec!["Track 10", "Track 2"]);
        assert!(f.is_active());
        let f = Filter {
            min_rating: 4,
            ..Default::default()
        };
        assert_eq!(q(&f), vec!["Track 10"]);
        let f = Filter {
            colors: [6].into(),
            ..Default::default()
        };
        assert_eq!(q(&f), vec!["Opener"]);
        let f = Filter {
            bpm_min: Some(125.0),
            bpm_max: Some(140.0),
            ..Default::default()
        };
        assert_eq!(q(&f), vec!["Track 2"]);
        let f = Filter {
            keys: ["Am".to_string()].into(),
            ..Default::default()
        };
        assert_eq!(q(&f), vec!["Track 10", "Track 2"]);
        let f = Filter {
            compatible_with: Some("9A".into()),
            ..Default::default()
        };
        assert_eq!(q(&f), vec!["Track 10", "Track 2"]);
        assert!(!Filter::default().is_active());
    }

    #[test]
    fn my_tag_source_and_column_text() {
        let lib = sample_library();
        let rows = run(
            &lib,
            &Query {
                source: Source::MyTag("dark".into()),
                ..Default::default()
            },
            today(),
        );
        assert_eq!(titles(&lib, &rows), vec!["Track 2"]);
        assert_eq!(Column::Rating.text(&lib, &rows[0]), "★★★☆☆");
        assert_eq!(Column::Bpm.text(&lib, &rows[0]), "128.00");
        assert_eq!(Column::Time.text(&lib, &rows[0]), "5:00");
        assert_eq!(format_size(61_568_242), "58.7 MB");
    }
}
