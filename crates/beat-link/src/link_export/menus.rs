//! Menu rows as players draw them: every row a database server sends is the
//! same sixteen-argument item message, using a few of the arguments.

use super::catalog::{key_name, Catalog, CatalogTrack, Sort, TrackIds};
use super::dbcodec::{Arg, Message};

/// The kind of an item message.
pub const MENU_ITEM: u16 = 0x4101;

/// Item types (argument 6).
pub mod item_type {
    pub const FOLDER: u32 = 0x01;
    pub const ALBUM: u32 = 0x02;
    pub const TITLE: u32 = 0x04;
    pub const GENRE: u32 = 0x06;
    pub const ARTIST: u32 = 0x07;
    pub const PLAYLIST: u32 = 0x08;
    pub const RATING: u32 = 0x0a;
    pub const DURATION: u32 = 0x0b;
    pub const TEMPO: u32 = 0x0d;
    pub const LABEL: u32 = 0x0e;
    pub const KEY: u32 = 0x0f;
    pub const BIT_RATE: u32 = 0x10;
    pub const YEAR: u32 = 0x11;
    pub const FILE_TYPE: u32 = 0x12;
    pub const COLOUR: u32 = 0x13;
    pub const COMMENT: u32 = 0x23;
    pub const HISTORY: u32 = 0x24;
    pub const ORIGINAL_ARTIST: u32 = 0x28;
    pub const REMIXER: u32 = 0x29;
    pub const DATE_ADDED: u32 = 0x2e;
    pub const INFO_UNKNOWN: u32 = 0x2f;
    pub const DELIVERY_TEXT_36: u32 = 0x36;
    pub const DELIVERY_TEXT_37: u32 = 0x37;
    pub const DELIVERY_ID: u32 = 0x4f;
    pub const PATH: u32 = 0x00;
    pub const TRACK: u32 = 0x2304;
    pub const ALL: u32 = 0xa0;
    pub const MENU_ARTIST: u32 = 0x81;
    pub const MENU_ALBUM: u32 = 0x82;
    pub const MENU_TRACK: u32 = 0x83;
    pub const MENU_PLAYLIST: u32 = 0x84;
    pub const MENU_BPM: u32 = 0x85;
    pub const MENU_RATING: u32 = 0x86;
    pub const MENU_KEY: u32 = 0x8b;
    pub const MENU_SEARCH: u32 = 0x91;
    pub const MENU_HISTORY: u32 = 0x95;
    pub const MENU_DEFAULT: u32 = 0xa1;
    pub const MENU_ALPHABET: u32 = 0xa2;
}

/// Track row flags (argument 7).
pub mod track_flags {
    pub const PLAYED: u32 = 0x100;
    pub const LISTED: u32 = 0x0100_0000;
}

/// One menu row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Item {
    pub a: u32,
    pub id: u32,
    pub text: String,
    pub text2: String,
    pub item_type: u32,
    pub flags: u32,
    pub c: u32,
    pub d: u32,
    pub e: u32,
    pub key: u32,
    pub art: u32,
    pub text3: String,
    pub f: u32,
}

/// A string argument's length as the item states it: UTF-16 bytes with the NUL.
fn utf16_len(text: &str) -> u32 {
    (text.encode_utf16().count() as u32 + 1) * 2
}

impl Item {
    pub fn message(&self, transaction: u32) -> Message {
        Message::new(
            transaction,
            MENU_ITEM,
            vec![
                Arg::Number(self.a),
                Arg::Number(self.id),
                Arg::Number(utf16_len(&self.text)),
                Arg::String(self.text.clone()),
                Arg::Number(utf16_len(&self.text2)),
                Arg::String(self.text2.clone()),
                Arg::Number(self.item_type),
                Arg::Number(self.flags),
                Arg::Number(self.c),
                Arg::Number(self.d),
                Arg::Number(self.e),
                Arg::Number(self.key),
                Arg::Number(self.art),
                Arg::Number(utf16_len(&self.text3)),
                Arg::String(self.text3.clone()),
                Arg::Number(self.f),
            ],
        )
    }

    /// A category heading, drawn between the special brackets players use.
    pub fn heading(id: u32, label: &str, item_type: u32) -> Item {
        Item {
            id,
            text: format!("\u{fffa}{label}\u{fffb}"),
            item_type,
            ..Item::default()
        }
    }

    /// The ⟨ALL⟩ row at the top of a list with more than one entry.
    pub fn all() -> Item {
        Item::heading(u32::MAX, "ALL", item_type::ALL)
    }

    pub fn named(id: u32, name: &str, item_type: u32) -> Item {
        Item {
            id,
            text: name.to_owned(),
            item_type,
            ..Item::default()
        }
    }

    pub fn line(a: u32, id: u32, text: &str, item_type: u32) -> Item {
        Item {
            a,
            id,
            text: text.to_owned(),
            item_type,
            ..Item::default()
        }
    }

    pub fn list(id: u32, name: &str, folder: bool, position: u32) -> Item {
        let item_type = if folder {
            item_type::FOLDER
        } else {
            item_type::PLAYLIST
        };
        Item {
            id,
            text: name.to_owned(),
            item_type,
            d: position,
            ..Item::default()
        }
    }
}

/// The root menu's categories: (heading id, menu item id, name, type).
const ROOT: [(u32, u32, &str, u32); 7] = [
    (2, 2, "ARTIST", item_type::MENU_ARTIST),
    (3, 3, "ALBUM", item_type::MENU_ALBUM),
    (4, 4, "TRACK", item_type::MENU_TRACK),
    (12, 11, "KEY", item_type::MENU_KEY),
    (5, 17, "PLAYLIST", item_type::MENU_PLAYLIST),
    (22, 19, "HISTORY", item_type::MENU_HISTORY),
    (18, 20, "SEARCH", item_type::MENU_SEARCH),
];

/// The root menu, keeping the categories the player says it can show (bit
/// `menu item id - 1` of its capability mask; a mask of 0 means all).
pub fn root_menu(capabilities: u32) -> Vec<Item> {
    ROOT.iter()
        .filter(|(_, menu_id, _, _)| capabilities == 0 || capabilities & (1 << (menu_id - 1)) != 0)
        .map(|&(id, _, name, kind)| Item::heading(id, name, kind))
        .collect()
}

pub fn sort_menu() -> Vec<Item> {
    Sort::OFFERED
        .iter()
        .map(|sort| {
            let (name, kind) = match sort {
                Sort::Default => ("DEFAULT", item_type::MENU_DEFAULT),
                Sort::Alphabet => ("ALPHABET", item_type::MENU_ALPHABET),
                Sort::Artist => ("ARTIST", item_type::MENU_ARTIST),
                Sort::Album => ("ALBUM", item_type::MENU_ALBUM),
                Sort::Bpm => ("BPM", item_type::MENU_BPM),
                Sort::Rating => ("RATING", item_type::MENU_RATING),
                Sort::Key => ("KEY", item_type::MENU_KEY),
            };
            Item::heading(sort.id(), name, kind)
        })
        .collect()
}

/// What the second line of a track row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Title,
    Artist,
    Album,
    Bpm,
    Rating,
    Genre,
    Comment,
    Duration,
    Remixer,
    Label,
    OriginalArtist,
    Key,
    Bitrate,
    Color,
    DateAdded,
}

impl Column {
    pub fn from_id(id: u32) -> Column {
        match id {
            2 => Column::Artist,
            3 => Column::Album,
            4 => Column::Bpm,
            5 => Column::Rating,
            6 => Column::Genre,
            7 => Column::Comment,
            8 => Column::Duration,
            9 => Column::Remixer,
            10 => Column::Label,
            11 => Column::OriginalArtist,
            12 => Column::Key,
            13 => Column::Bitrate,
            15 => Column::Color,
            17 => Column::DateAdded,
            _ => Column::Title,
        }
    }

    /// The column a sort order shows, when the player asks for that.
    pub fn for_sort(sort: Sort) -> Option<Column> {
        match sort {
            Sort::Default | Sort::Alphabet => None,
            Sort::Artist => Some(Column::Artist),
            Sort::Album => Some(Column::Album),
            Sort::Bpm => Some(Column::Bpm),
            Sort::Rating => Some(Column::Rating),
            Sort::Key => Some(Column::Key),
        }
    }

    fn item_type(self, value: u32) -> u32 {
        let secondary = match self {
            Column::Title => 0,
            Column::Album => item_type::ALBUM,
            Column::Genre => item_type::GENRE,
            Column::Artist => item_type::ARTIST,
            Column::Rating => item_type::RATING,
            Column::Duration => item_type::DURATION,
            Column::Bpm => item_type::TEMPO,
            Column::Label => item_type::LABEL,
            Column::Key => item_type::KEY,
            Column::Bitrate => item_type::BIT_RATE,
            Column::Color => item_type::COLOUR + value.min(8),
            Column::Comment => item_type::COMMENT,
            Column::OriginalArtist => item_type::ORIGINAL_ARTIST,
            Column::Remixer => item_type::REMIXER,
            Column::DateAdded => item_type::DATE_ADDED,
        };
        (secondary << 8) | item_type::TITLE
    }
}

fn format_bpm(bpm_x100: u32) -> String {
    if bpm_x100 == 0 {
        return String::new();
    }
    let tenths = (bpm_x100 + 5) / 10;
    format!("{}.{} bpm", tenths / 10, tenths % 10)
}

fn join(first: &str, second: &str) -> String {
    match (first.is_empty(), second.is_empty()) {
        (true, _) => second.to_owned(),
        (_, true) => first.to_owned(),
        _ => format!("{first} - {second}"),
    }
}

/// The text and value of a track's secondary column.
fn column_value(
    track: &CatalogTrack,
    ids: TrackIds,
    catalog: &Catalog,
    column: Column,
) -> (String, u32) {
    match column {
        Column::Title => (String::new(), 0),
        Column::Artist => (track.artist.clone(), ids.artist),
        Column::Album => (track.album.clone(), ids.album),
        Column::Genre => (catalog.genre_name(ids.genre).to_owned(), ids.genre),
        Column::Label => (catalog.label_name(ids.label).to_owned(), ids.label),
        Column::Rating => ("★".repeat(track.rating.min(5) as usize), track.rating),
        Column::Duration => (
            format!("{}:{:02}", track.duration_s / 60, track.duration_s % 60),
            track.duration_s,
        ),
        Column::Bpm => (format_bpm(track.bpm_x100), track.bpm_x100),
        Column::Key => (key_name(ids.key).to_owned(), ids.key),
        Column::Bitrate => (String::new(), track.bitrate),
        Column::Color => (String::new(), track.color),
        Column::Comment => (track.comment.clone(), track.id),
        Column::DateAdded => (track.date_added.clone(), track.id),
        Column::OriginalArtist => (track.original_artist.clone(), 0),
        Column::Remixer => (track.remixer.clone(), 0),
    }
}

/// A track as a list row.
pub fn track_item(
    catalog: &Catalog,
    id: u32,
    column: Column,
    sort_text: bool,
    flags: u32,
    position: u32,
) -> Option<Item> {
    let track = catalog.track(id)?;
    let ids = catalog.ids(id);
    let (mut text2, value) = column_value(track, ids, catalog, column);
    if sort_text {
        let bpm = format_bpm(track.bpm_x100);
        let key = key_name(ids.key);
        match column {
            Column::Bpm => text2 = join(&bpm, key),
            Column::Key => text2 = join(key, &bpm),
            _ => {}
        }
    }
    let a = if matches!(column, Column::Comment | Column::DateAdded) {
        id
    } else {
        value
    };
    Some(Item {
        a,
        id,
        text: track.title.clone(),
        text2,
        item_type: column.item_type(value),
        flags,
        c: id,
        d: position,
        e: 0x100,
        key: ids.key,
        art: ids.key,
        text3: key_name(ids.key).to_owned(),
        f: track.bpm_x100,
    })
}

/// The sixteen rows of a track's metadata, in the order the player expects.
pub fn metadata_rows(catalog: &Catalog, id: u32, legacy: bool) -> Vec<Item> {
    let (Some(t), Some(title)) = (
        catalog.track(id),
        track_item(catalog, id, Column::Artist, false, 0, 0),
    ) else {
        return Vec::new();
    };
    let ids = catalog.ids(id);
    let artist = Item::line(1, ids.artist, &t.artist, item_type::ARTIST);
    let album = Item::line(1, ids.album, &t.album, item_type::ALBUM);
    let duration = Item::line(0, t.duration_s, "", item_type::DURATION);
    let tempo = Item::line(0, t.bpm_x100, "", item_type::TEMPO);
    let key = Item::line(1, ids.key, key_name(ids.key), item_type::KEY);
    let rating = Item::line(0, t.rating, "", item_type::RATING);
    let colour = Item::line(0, t.color, "", item_type::COLOUR);
    let genre = Item::line(0, ids.genre, &t.genre, item_type::GENRE);
    let date_added = Item::line(1, id, &t.date_added, item_type::DATE_ADDED);
    let comment = Item::line(0, id, &t.comment, item_type::COMMENT);
    let year = Item::line(0, t.year, "", item_type::YEAR);
    let bitrate = Item::line(0, t.bitrate, "", item_type::BIT_RATE);
    let label = Item::line(0, ids.label, &t.label, item_type::LABEL);
    let original = Item::line(0, 0, &t.original_artist, item_type::ORIGINAL_ARTIST);
    let remixer = Item::line(0, 0, &t.remixer, item_type::REMIXER);
    if legacy {
        vec![
            title, artist, album, duration, tempo, comment, key, rating, colour, genre, date_added,
            bitrate, year, label, original, remixer,
        ]
    } else {
        vec![
            title, artist, album, duration, tempo, key, rating, colour, genre, date_added, comment,
            year, bitrate, label, original, remixer,
        ]
    }
}

/// What a player reads before loading a track: above all, where the file is.
pub fn track_info_rows(catalog: &Catalog, id: u32) -> Vec<Item> {
    let Some(t) = catalog.track(id) else {
        return Vec::new();
    };
    let ids = catalog.ids(id);
    let path = t.path.to_string_lossy().replace('\\', "/");
    let size = u32::try_from(t.file_size).unwrap_or(u32::MAX);
    vec![
        Item {
            a: 1,
            id: if t.file_type == 0 { 1 } else { t.file_type },
            item_type: item_type::TRACK,
            e: 0x100,
            key: ids.key,
            art: ids.key,
            text3: key_name(ids.key).to_owned(),
            f: t.bpm_x100,
            ..Item::default()
        },
        Item::line(0, t.duration_s, "", item_type::DURATION),
        Item::line(0, t.bpm_x100, "", item_type::TEMPO),
        Item::line(0, id, &t.comment, item_type::COMMENT),
        Item::line(size, id, &path, item_type::PATH),
        Item::line(0, 1, "", item_type::INFO_UNKNOWN),
        Item::line(0, ids.key, key_name(ids.key), item_type::KEY),
    ]
}

/// What a player reports to KUVO about a track it loaded.
pub fn delivery_rows(catalog: &Catalog, id: u32) -> Vec<Item> {
    let Some(t) = catalog.track(id) else {
        return Vec::new();
    };
    let ids = catalog.ids(id);
    vec![
        Item::line(0, 0, "", item_type::DELIVERY_TEXT_36),
        Item::line(0, ids.artist, &t.artist, item_type::ARTIST),
        Item::line(0, ids.key, "", item_type::KEY),
        Item::line(0, t.duration_s, "", item_type::DURATION),
        Item {
            a: id,
            id,
            text: t.title.clone(),
            item_type: item_type::TITLE,
            flags: track_flags::LISTED,
            c: id,
            e: 0x100,
            f: t.bpm_x100,
            ..Item::default()
        },
        Item::line(0, id, &t.comment, item_type::COMMENT),
        Item::line(0, ids.album, &t.album, item_type::ALBUM),
        Item::line(0, t.bpm_x100, "", item_type::TEMPO),
        Item::line(0, id, "", item_type::DELIVERY_TEXT_37),
        Item::line(0, ids.label, &t.label, item_type::LABEL),
        Item::line(0, t.file_type, "", item_type::FILE_TYPE),
        Item::line(0, ids.genre, &t.genre, item_type::GENRE),
        Item {
            a: id,
            item_type: item_type::DELIVERY_ID,
            c: 1,
            ..Item::default()
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link_export::catalog::CatalogTrack;
    use std::path::PathBuf;

    fn catalog() -> Catalog {
        Catalog::new(
            vec![CatalogTrack {
                id: 42,
                title: "Anti-Brake Engine".into(),
                artist: "JAMIE & Lucas Bergen".into(),
                key: "Am".into(),
                bpm_x100: 12800,
                file_type: 5,
                file_size: 1234,
                path: PathBuf::from("/Users/dj/Music/a.flac"),
                ..CatalogTrack::default()
            }],
            Vec::new(),
            Vec::new(),
        )
    }

    #[test]
    fn items_have_sixteen_arguments_with_utf16_lengths() {
        let m = Item::named(3, "Ab", item_type::ARTIST).message(9);
        assert_eq!(m.args.len(), 16);
        assert_eq!(m.args[2], Arg::Number(6));
        assert_eq!(m.args[4], Arg::Number(2));
    }

    #[test]
    fn root_menu_honours_the_capability_mask() {
        assert_eq!(root_menu(0x00ff_ffff).len(), 7);
        let only_tracks = root_menu(1 << 3);
        assert_eq!(only_tracks.len(), 1);
        assert_eq!(only_tracks[0].text, "\u{fffa}TRACK\u{fffb}");
    }

    #[test]
    fn track_rows_carry_title_artist_key_and_tempo() {
        let c = catalog();
        let item = track_item(&c, 42, Column::Artist, false, 0, 7).unwrap();
        assert_eq!(item.text, "Anti-Brake Engine");
        assert_eq!(item.text2, "JAMIE & Lucas Bergen");
        assert_eq!(item.item_type, 0x0704);
        assert_eq!(
            (item.c, item.d, item.e, item.key, item.f),
            (42, 7, 0x100, 15, 12800)
        );
        let by_bpm = track_item(&c, 42, Column::Bpm, true, 0, 0).unwrap();
        assert_eq!(by_bpm.text2, "128.0 bpm - Am");
    }

    #[test]
    fn track_info_names_the_file() {
        let rows = track_info_rows(&catalog(), 42);
        assert_eq!(rows.len(), 7);
        assert_eq!(rows[0].id, 5);
        assert_eq!(rows[4].text, "/Users/dj/Music/a.flac");
        assert_eq!(rows[4].a, 1234);
        assert_eq!(metadata_rows(&catalog(), 42, false).len(), 16);
        assert_eq!(delivery_rows(&catalog(), 42).len(), 13);
    }
}
