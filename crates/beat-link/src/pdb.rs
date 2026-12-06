//! Reading rekordbox `export.pdb` (DeviceSQL) databases, as written to USB and SD
//! media. Port of crate-digger's `Database` class and the parts of its
//! `rekordbox_pdb.ksy` Kaitai specification needed for track metadata.
//!
//! The file is a sequence of fixed-size pages. Page 0 lists the tables; each table
//! is a linked list of pages whose heaps hold rows, located through row groups that
//! grow backwards from the end of the page.

use std::collections::HashMap;
use std::io;
use std::path::Path;

/// Kinds of table found in an export.
pub mod page_type {
    pub const TRACKS: u32 = 0;
    pub const GENRES: u32 = 1;
    pub const ARTISTS: u32 = 2;
    pub const ALBUMS: u32 = 3;
    pub const LABELS: u32 = 4;
    pub const KEYS: u32 = 5;
    pub const COLORS: u32 = 6;
    pub const PLAYLIST_TREE: u32 = 7;
    pub const PLAYLIST_ENTRIES: u32 = 8;
    pub const HISTORY_PLAYLISTS: u32 = 11;
    pub const HISTORY_ENTRIES: u32 = 12;
    pub const ARTWORK: u32 = 13;
}

const PAGE_HEADER_LEN: usize = 0x28;

/// A track row: the fields Beat Link uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackRow {
    pub id: u32,
    pub title: String,
    pub artist_id: u32,
    pub original_artist_id: u32,
    pub remixer_id: u32,
    pub composer_id: u32,
    pub album_id: u32,
    pub label_id: u32,
    pub genre_id: u32,
    pub key_id: u32,
    pub color_id: u8,
    pub artwork_id: u32,
    /// Seconds.
    pub duration: u16,
    /// BPM times 100.
    pub tempo: u32,
    pub rating: u8,
    pub year: u16,
    pub bitrate: u32,
    pub sample_rate: u32,
    /// Bits per sample.
    pub sample_depth: u16,
    pub track_number: u32,
    pub disc_number: u16,
    pub play_count: u16,
    /// Bytes.
    pub file_size: u32,
    pub isrc: String,
    pub mix_name: String,
    pub release_date: String,
    pub comment: String,
    pub date_added: String,
    pub analyze_path: String,
    pub file_path: String,
    pub filename: String,
}

/// A playlist or playlist folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlaylistRow {
    pub id: u32,
    /// The folder holding it, 0 at the top level.
    pub parent_id: u32,
    /// Its position within its folder.
    pub sort_order: u32,
    pub is_folder: bool,
    pub name: String,
}

/// A history list (rekordbox's HISTORY 001 and so on).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryRow {
    pub id: u32,
    pub name: String,
}

/// One track's place in a playlist or history list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntryRow {
    /// The playlist or history list.
    pub list_id: u32,
    pub track_id: u32,
    /// Its position in the list.
    pub index: u32,
}

/// A parsed `export.pdb`.
#[derive(Debug, Clone, Default)]
pub struct Database {
    pub tracks: HashMap<u32, TrackRow>,
    pub artists: HashMap<u32, String>,
    pub albums: HashMap<u32, String>,
    pub genres: HashMap<u32, String>,
    pub labels: HashMap<u32, String>,
    pub keys: HashMap<u32, String>,
    pub colors: HashMap<u32, String>,
    pub artwork: HashMap<u32, String>,
    /// The playlist tree: folders and playlists, in no particular order.
    pub playlists: Vec<PlaylistRow>,
    pub playlist_entries: Vec<EntryRow>,
    pub histories: Vec<HistoryRow>,
    pub history_entries: Vec<EntryRow>,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    b.get(at..at + 2).map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// Decode a DeviceSQL string starting at `at` within `page`.
pub fn device_sql_string(page: &[u8], at: usize) -> Option<String> {
    let kind = *page.get(at)?;
    match kind {
        0x40 => {
            let len = usize::from(u16_at(page, at + 1)?);
            let text = page.get(at + 4..at + len.max(4))?;
            Some(String::from_utf8_lossy(text).into_owned())
        }
        0x90 => {
            let len = usize::from(u16_at(page, at + 1)?);
            let text = page.get(at + 4..at + len.max(4))?;
            let units: Vec<u16> = text
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            Some(
                String::from_utf16_lossy(&units)
                    .trim_end_matches('\0')
                    .to_string(),
            )
        }
        k if k & 1 == 1 => {
            let len = usize::from(k >> 1).saturating_sub(1);
            let text = page.get(at + 1..at + 1 + len)?;
            Some(String::from_utf8_lossy(text).into_owned())
        }
        _ => None,
    }
}

/// Errors reading a database.
#[derive(Debug, thiserror::Error)]
pub enum PdbError {
    #[error("file too short or malformed: {0}")]
    Malformed(&'static str),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

struct Table {
    kind: u32,
    first_page: u32,
    last_page: u32,
}

impl Database {
    /// Read and parse a database file.
    pub fn open(path: &Path) -> Result<Database, PdbError> {
        let bytes = std::fs::read(path)?;
        Self::parse(&bytes)
    }

    /// Parse a database held in memory.
    pub fn parse(bytes: &[u8]) -> Result<Database, PdbError> {
        let len_page = u32_at(bytes, 4).ok_or(PdbError::Malformed("header"))? as usize;
        let num_tables = u32_at(bytes, 8).ok_or(PdbError::Malformed("header"))? as usize;
        if !(512..=65536).contains(&len_page) || num_tables > 64 {
            return Err(PdbError::Malformed("implausible page size or table count"));
        }
        let mut tables = Vec::with_capacity(num_tables);
        for i in 0..num_tables {
            let base = 0x1c + i * 16;
            tables.push(Table {
                kind: u32_at(bytes, base).ok_or(PdbError::Malformed("table list"))?,
                first_page: u32_at(bytes, base + 8).ok_or(PdbError::Malformed("table list"))?,
                last_page: u32_at(bytes, base + 12).ok_or(PdbError::Malformed("table list"))?,
            });
        }
        let mut db = Database::default();
        for table in &tables {
            for (page, row) in rows(bytes, len_page, table) {
                db.index_row(table.kind, page, row);
            }
        }
        Ok(db)
    }

    fn index_row(&mut self, kind: u32, page: &[u8], at: usize) {
        let name_at = |near: usize, far: usize| -> Option<String> {
            let subtype = u16_at(page, at)?;
            let ofs = if subtype & 0x04 == 0x04 {
                usize::from(u16_at(page, at + far)?)
            } else {
                usize::from(*page.get(at + near)?)
            };
            device_sql_string(page, at + ofs)
        };
        match kind {
            page_type::TRACKS => {
                if let Some(t) = parse_track(page, at) {
                    self.tracks.insert(t.id, t);
                }
            }
            page_type::ARTISTS => {
                if let (Some(id), Some(name)) = (u32_at(page, at + 4), name_at(9, 0x0a)) {
                    self.artists.insert(id, name);
                }
            }
            page_type::ALBUMS => {
                if let (Some(id), Some(name)) = (u32_at(page, at + 12), name_at(21, 0x16)) {
                    self.albums.insert(id, name);
                }
            }
            page_type::GENRES => {
                if let (Some(id), Some(name)) = (u32_at(page, at), device_sql_string(page, at + 4))
                {
                    self.genres.insert(id, name);
                }
            }
            page_type::LABELS => {
                if let (Some(id), Some(name)) = (u32_at(page, at), device_sql_string(page, at + 4))
                {
                    self.labels.insert(id, name);
                }
            }
            page_type::KEYS => {
                if let (Some(id), Some(name)) = (u32_at(page, at), device_sql_string(page, at + 8))
                {
                    self.keys.insert(id, name);
                }
            }
            page_type::COLORS => {
                if let (Some(id), Some(name)) =
                    (u16_at(page, at + 5), device_sql_string(page, at + 8))
                {
                    self.colors.insert(u32::from(id), name);
                }
            }
            page_type::ARTWORK => {
                if let (Some(id), Some(path)) = (u32_at(page, at), device_sql_string(page, at + 4))
                {
                    self.artwork.insert(id, path);
                }
            }
            page_type::PLAYLIST_TREE => {
                let row = (|| {
                    Some(PlaylistRow {
                        parent_id: u32_at(page, at)?,
                        sort_order: u32_at(page, at + 8)?,
                        id: u32_at(page, at + 12)?,
                        is_folder: u32_at(page, at + 16)? != 0,
                        name: device_sql_string(page, at + 20)?,
                    })
                })();
                self.playlists.extend(row);
            }
            page_type::PLAYLIST_ENTRIES => {
                if let (Some(index), Some(track_id), Some(list_id)) =
                    (u32_at(page, at), u32_at(page, at + 4), u32_at(page, at + 8))
                {
                    self.playlist_entries.push(EntryRow {
                        list_id,
                        track_id,
                        index,
                    });
                }
            }
            page_type::HISTORY_PLAYLISTS => {
                if let (Some(id), Some(name)) = (u32_at(page, at), device_sql_string(page, at + 4))
                {
                    self.histories.push(HistoryRow { id, name });
                }
            }
            page_type::HISTORY_ENTRIES => {
                if let (Some(track_id), Some(list_id), Some(index)) =
                    (u32_at(page, at), u32_at(page, at + 4), u32_at(page, at + 8))
                {
                    self.history_entries.push(EntryRow {
                        list_id,
                        track_id,
                        index,
                    });
                }
            }
            _ => {}
        }
    }
}

/// Iterate over (page bytes, row offset within page) for every present row of a table.
fn rows<'a>(bytes: &'a [u8], len_page: usize, table: &Table) -> Vec<(&'a [u8], usize)> {
    let mut result = Vec::new();
    let mut index = table.first_page as usize;
    let mut visited = std::collections::HashSet::new();
    loop {
        if !visited.insert(index) {
            break; // Defend against cycles in a corrupt file.
        }
        let start = index * len_page;
        let Some(page) = bytes.get(start..start + len_page) else {
            break;
        };
        let page_kind = u32_at(page, 8).unwrap_or(u32::MAX);
        let flags = page[0x1b];
        if page_kind == table.kind && flags & 0x40 == 0 {
            let packed = u32::from(page[0x18])
                | (u32::from(page[0x19]) << 8)
                | (u32::from(page[0x1a]) << 16);
            let num_row_offsets = (packed & 0x1fff) as usize;
            if num_row_offsets > 0 {
                let groups = (num_row_offsets - 1) / 16 + 1;
                for g in 0..groups {
                    let base = len_page.saturating_sub(g * 0x24);
                    let Some(present) = base.checked_sub(4).and_then(|p| u16_at(page, p)) else {
                        continue;
                    };
                    for r in 0..16 {
                        if g * 16 + r >= num_row_offsets {
                            break;
                        }
                        if (present >> r) & 1 == 0 {
                            continue;
                        }
                        let Some(ofs) = base.checked_sub(6 + 2 * r).and_then(|p| u16_at(page, p))
                        else {
                            continue;
                        };
                        let at = PAGE_HEADER_LEN + usize::from(ofs);
                        if at < len_page {
                            result.push((page, at));
                        }
                    }
                }
            }
        }
        if index == table.last_page as usize || page_kind != table.kind {
            break;
        }
        match u32_at(page, 12) {
            Some(next) => index = next as usize,
            None => break,
        }
    }
    result
}

fn parse_track(page: &[u8], at: usize) -> Option<TrackRow> {
    let u32f = |o: usize| u32_at(page, at + o);
    let u16f = |o: usize| u16_at(page, at + o);
    let string = |i: usize| -> String {
        u16_at(page, at + 0x5e + 2 * i)
            .and_then(|ofs| device_sql_string(page, at + usize::from(ofs)))
            .unwrap_or_default()
    };
    Some(TrackRow {
        sample_rate: u32f(8)?,
        composer_id: u32f(12)?,
        file_size: u32f(16)?,
        artwork_id: u32f(28)?,
        key_id: u32f(32)?,
        original_artist_id: u32f(36)?,
        label_id: u32f(40)?,
        remixer_id: u32f(44)?,
        bitrate: u32f(48)?,
        track_number: u32f(52)?,
        tempo: u32f(56)?,
        genre_id: u32f(60)?,
        album_id: u32f(64)?,
        artist_id: u32f(68)?,
        id: u32f(72)?,
        disc_number: u16f(76)?,
        play_count: u16f(78)?,
        year: u16f(80)?,
        sample_depth: u16f(82)?,
        duration: u16f(84)?,
        color_id: *page.get(at + 88)?,
        rating: *page.get(at + 89)?,
        isrc: string(0),
        date_added: string(10),
        release_date: string(11),
        mix_name: string(12),
        analyze_path: string(14),
        comment: string(16),
        title: string(17),
        filename: string(19),
        file_path: string(20),
    })
}

/// Builds `export.pdb` files. Used by tests (this rewrite has no sample exports to
/// test against) and to describe the format precisely.
#[doc(hidden)]
pub mod writer {
    use super::page_type;

    const LEN_PAGE: usize = 4096;

    /// Encode a DeviceSQL string (short ASCII when possible, otherwise UTF-16LE).
    pub fn encode_string(s: &str) -> Vec<u8> {
        if s.is_ascii() && s.len() <= 126 {
            let mut v = vec![(((s.len() + 1) * 2) + 1) as u8];
            v.extend_from_slice(s.as_bytes());
            v
        } else {
            let units: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            let mut v = vec![0x90];
            v.extend_from_slice(&((units.len() + 4) as u16).to_le_bytes());
            v.push(0);
            v.extend(units);
            v
        }
    }

    /// A track to write.
    #[derive(Debug, Clone, Default)]
    pub struct Track {
        pub id: u32,
        pub title: String,
        pub artist_id: u32,
        pub original_artist_id: u32,
        pub remixer_id: u32,
        pub album_id: u32,
        pub label_id: u32,
        pub genre_id: u32,
        pub key_id: u32,
        pub color_id: u8,
        pub artwork_id: u32,
        pub duration: u16,
        pub tempo: u32,
        pub rating: u8,
        pub year: u16,
        pub bitrate: u32,
        pub comment: String,
        pub date_added: String,
        pub analyze_path: String,
        pub file_path: String,
        pub filename: String,
        pub file_size: u32,
        pub play_count: u16,
        pub mix_name: String,
    }

    /// Collects rows and writes a database.
    #[derive(Default)]
    pub struct Builder {
        tables: Vec<(u32, Vec<Vec<u8>>)>,
    }

    impl Builder {
        fn add(&mut self, kind: u32, row: Vec<u8>) {
            match self.tables.iter_mut().find(|(k, _)| *k == kind) {
                Some((_, rows)) => rows.push(row),
                None => self.tables.push((kind, vec![row])),
            }
        }

        pub fn artist(&mut self, id: u32, name: &str) -> &mut Self {
            let mut r = Vec::new();
            r.extend_from_slice(&0x60u16.to_le_bytes());
            r.extend_from_slice(&0u16.to_le_bytes());
            r.extend_from_slice(&id.to_le_bytes());
            r.push(0x03);
            r.push(10);
            r.extend(encode_string(name));
            self.add(page_type::ARTISTS, r);
            self
        }

        pub fn album(&mut self, id: u32, name: &str) -> &mut Self {
            let mut r = Vec::new();
            r.extend_from_slice(&0x80u16.to_le_bytes());
            r.extend_from_slice(&0u16.to_le_bytes());
            r.extend_from_slice(&0u32.to_le_bytes());
            r.extend_from_slice(&0u32.to_le_bytes());
            r.extend_from_slice(&id.to_le_bytes());
            r.extend_from_slice(&0u32.to_le_bytes());
            r.push(0x03);
            r.push(22);
            r.extend(encode_string(name));
            self.add(page_type::ALBUMS, r);
            self
        }

        fn id_name(&mut self, kind: u32, id: u32, name: &str) -> &mut Self {
            let mut r = id.to_le_bytes().to_vec();
            r.extend(encode_string(name));
            self.add(kind, r);
            self
        }

        pub fn genre(&mut self, id: u32, name: &str) -> &mut Self {
            self.id_name(page_type::GENRES, id, name)
        }
        pub fn label(&mut self, id: u32, name: &str) -> &mut Self {
            self.id_name(page_type::LABELS, id, name)
        }
        pub fn artwork(&mut self, id: u32, path: &str) -> &mut Self {
            self.id_name(page_type::ARTWORK, id, path)
        }

        /// A playlist (or, with `is_folder`, a folder) in folder `parent_id`.
        pub fn playlist(
            &mut self,
            id: u32,
            parent_id: u32,
            sort_order: u32,
            is_folder: bool,
            name: &str,
        ) -> &mut Self {
            let mut r = Vec::new();
            for v in [parent_id, 0, sort_order, id, u32::from(is_folder)] {
                r.extend_from_slice(&v.to_le_bytes());
            }
            r.extend(encode_string(name));
            self.add(page_type::PLAYLIST_TREE, r);
            self
        }

        pub fn playlist_entry(&mut self, playlist_id: u32, track_id: u32, index: u32) -> &mut Self {
            let r = [index, track_id, playlist_id]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect();
            self.add(page_type::PLAYLIST_ENTRIES, r);
            self
        }

        pub fn history(&mut self, id: u32, name: &str) -> &mut Self {
            self.id_name(page_type::HISTORY_PLAYLISTS, id, name)
        }

        pub fn history_entry(&mut self, history_id: u32, track_id: u32, index: u32) -> &mut Self {
            let r = [track_id, history_id, index]
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect();
            self.add(page_type::HISTORY_ENTRIES, r);
            self
        }

        pub fn key(&mut self, id: u32, name: &str) -> &mut Self {
            let mut r = id.to_le_bytes().to_vec();
            r.extend_from_slice(&id.to_le_bytes());
            r.extend(encode_string(name));
            self.add(page_type::KEYS, r);
            self
        }

        pub fn color(&mut self, id: u16, name: &str) -> &mut Self {
            let mut r = vec![0u8; 5];
            r.extend_from_slice(&id.to_le_bytes());
            r.push(0);
            r.extend(encode_string(name));
            self.add(page_type::COLORS, r);
            self
        }

        pub fn track(&mut self, t: &Track) -> &mut Self {
            let mut r = vec![0u8; 0x88];
            let put32 =
                |r: &mut Vec<u8>, o: usize, v: u32| r[o..o + 4].copy_from_slice(&v.to_le_bytes());
            let put16 =
                |r: &mut Vec<u8>, o: usize, v: u16| r[o..o + 2].copy_from_slice(&v.to_le_bytes());
            put16(&mut r, 0, 0x24);
            put32(&mut r, 8, 44100);
            put32(&mut r, 16, t.file_size);
            put32(&mut r, 28, t.artwork_id);
            put32(&mut r, 32, t.key_id);
            put32(&mut r, 36, t.original_artist_id);
            put32(&mut r, 40, t.label_id);
            put32(&mut r, 44, t.remixer_id);
            put32(&mut r, 48, t.bitrate);
            put32(&mut r, 56, t.tempo);
            put32(&mut r, 60, t.genre_id);
            put32(&mut r, 64, t.album_id);
            put32(&mut r, 68, t.artist_id);
            put32(&mut r, 72, t.id);
            put16(&mut r, 78, t.play_count);
            put16(&mut r, 80, t.year);
            put16(&mut r, 84, t.duration);
            r[88] = t.color_id;
            r[89] = t.rating;
            let empty = String::new();
            let strings: Vec<&String> = (0..21)
                .map(|i| match i {
                    10 => &t.date_added,
                    12 => &t.mix_name,
                    14 => &t.analyze_path,
                    16 => &t.comment,
                    17 => &t.title,
                    19 => &t.filename,
                    20 => &t.file_path,
                    _ => &empty,
                })
                .collect();
            for (i, s) in strings.iter().enumerate() {
                let ofs = r.len() as u16;
                put16(&mut r, 0x5e + 2 * i, ofs);
                r.extend(encode_string(s));
            }
            self.add(page_type::TRACKS, r);
            self
        }

        /// Write the database, spreading each table's rows across as many linked
        /// pages as needed (exercising the page chain the way large exports do).
        pub fn build(&self) -> Vec<u8> {
            // Lay out pages first: (table kind, rows on that page).
            let mut table_pages: Vec<(u32, Vec<Vec<&Vec<u8>>>)> = Vec::new();
            for (kind, rows) in &self.tables {
                let mut pages: Vec<Vec<&Vec<u8>>> = vec![Vec::new()];
                let mut used = 0usize;
                for row in rows {
                    let current = pages.last().unwrap().len() + 1;
                    let index_bytes = current.div_ceil(16) * 0x24;
                    let padded = row.len() + (row.len() % 4);
                    if super::PAGE_HEADER_LEN + used + padded + index_bytes > LEN_PAGE {
                        pages.push(Vec::new());
                        used = 0;
                    }
                    pages.last_mut().unwrap().push(row);
                    used += padded;
                }
                table_pages.push((*kind, pages));
            }
            let total_pages: usize = 1 + table_pages.iter().map(|(_, p)| p.len()).sum::<usize>();
            let mut out = vec![0u8; LEN_PAGE * total_pages];
            out[4..8].copy_from_slice(&(LEN_PAGE as u32).to_le_bytes());
            out[8..12].copy_from_slice(&(table_pages.len() as u32).to_le_bytes());
            out[12..16].copy_from_slice(&(total_pages as u32).to_le_bytes());
            let mut next_index = 1usize;
            for (i, (kind, pages)) in table_pages.iter().enumerate() {
                let first = next_index;
                let last = next_index + pages.len() - 1;
                let base = 0x1c + i * 16;
                out[base..base + 4].copy_from_slice(&kind.to_le_bytes());
                out[base + 8..base + 12].copy_from_slice(&(first as u32).to_le_bytes());
                out[base + 12..base + 16].copy_from_slice(&(last as u32).to_le_bytes());
                for rows in pages {
                    let page_index = next_index;
                    next_index += 1;
                    let next_page = if page_index == last {
                        total_pages
                    } else {
                        page_index + 1
                    };
                    let page = &mut out[page_index * LEN_PAGE..(page_index + 1) * LEN_PAGE];
                    page[4..8].copy_from_slice(&(page_index as u32).to_le_bytes());
                    page[8..12].copy_from_slice(&kind.to_le_bytes());
                    page[12..16].copy_from_slice(&(next_page as u32).to_le_bytes());
                    let n = rows.len() as u32;
                    let packed = n | (n << 13);
                    page[0x18] = packed as u8;
                    page[0x19] = (packed >> 8) as u8;
                    page[0x1a] = (packed >> 16) as u8;
                    page[0x1b] = 0x34;
                    let mut heap = 0usize;
                    for (r, row) in rows.iter().enumerate() {
                        let at = super::PAGE_HEADER_LEN + heap;
                        page[at..at + row.len()].copy_from_slice(row);
                        let g = r / 16;
                        let within = r % 16;
                        let group_base = LEN_PAGE - g * 0x24;
                        let flags_at = group_base - 4;
                        let flags = u16::from_le_bytes([page[flags_at], page[flags_at + 1]])
                            | (1 << within);
                        page[flags_at..flags_at + 2].copy_from_slice(&flags.to_le_bytes());
                        let ofs_at = group_base - (6 + 2 * within);
                        page[ofs_at..ofs_at + 2].copy_from_slice(&(heap as u16).to_le_bytes());
                        heap += row.len() + (row.len() % 4);
                    }
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::writer::{Builder, Track};
    use super::*;

    #[test]
    fn strings_round_trip() {
        for s in ["", "Hello", "Ünïcödé Ärtist", &"x".repeat(200)] {
            let enc = writer::encode_string(s);
            assert_eq!(device_sql_string(&enc, 0).as_deref(), Some(s));
        }
        // Long ASCII form, which we do not write but must read.
        let mut long = vec![0x40];
        long.extend_from_slice(&(4u16 + 3).to_le_bytes());
        long.push(0);
        long.extend_from_slice(b"abc");
        assert_eq!(device_sql_string(&long, 0).as_deref(), Some("abc"));
    }

    #[test]
    fn parses_built_database() {
        let mut b = Builder::default();
        b.artist(1, "Gareth Emery").artist(2, "Remixer Person");
        b.album(5, "Concrete Angel")
            .genre(7, "Trance")
            .label(9, "Garuda")
            .key(3, "G")
            .color(1, "Pink");
        b.artwork(11, "/PIONEER/Artwork/00001/a1.jpg");
        for id in 1..=20u32 {
            b.track(&Track {
                id,
                title: format!("Track {id}"),
                artist_id: 1,
                remixer_id: 2,
                album_id: 5,
                genre_id: 7,
                label_id: 9,
                key_id: 3,
                color_id: 1,
                artwork_id: 11,
                duration: 300,
                tempo: 13000,
                rating: 4,
                year: 2012,
                comment: "Ünïcödé comment".into(),
                analyze_path: format!("/PIONEER/USBANLZ/P000/{id:08X}/ANLZ0000.DAT"),
                ..Default::default()
            });
        }
        let db = Database::parse(&b.build()).unwrap();
        assert_eq!(
            db.tracks.len(),
            20,
            "rows spanning two row groups are all found"
        );
        let t = &db.tracks[&17];
        assert_eq!(t.title, "Track 17");
        assert_eq!(t.tempo, 13000);
        assert_eq!(t.duration, 300);
        assert_eq!(t.remixer_id, 2);
        assert_eq!(t.comment, "Ünïcödé comment");
        assert_eq!(
            t.analyze_path,
            "/PIONEER/USBANLZ/P000/00000011/ANLZ0000.DAT"
        );
        assert_eq!(db.artists[&1], "Gareth Emery");
        assert_eq!(db.albums[&5], "Concrete Angel");
        assert_eq!(db.genres[&7], "Trance");
        assert_eq!(db.labels[&9], "Garuda");
        assert_eq!(db.keys[&3], "G");
        assert_eq!(db.colors[&1], "Pink");
        assert_eq!(db.artwork[&11], "/PIONEER/Artwork/00001/a1.jpg");
    }

    #[test]
    fn parses_playlists_and_histories() {
        let mut b = Builder::default();
        for id in 1..=3u32 {
            b.track(&Track {
                id,
                title: format!("Track {id}"),
                filename: format!("track{id}.mp3"),
                file_path: format!("/Contents/track{id}.mp3"),
                file_size: 1000 * id,
                play_count: 2,
                mix_name: "Extended Mix".into(),
                ..Default::default()
            });
        }
        b.playlist(10, 0, 0, true, "Gigs")
            .playlist(11, 10, 1, false, "Berlin")
            .playlist(12, 0, 1, false, "Ünïcödé Warmup");
        b.playlist_entry(11, 3, 1)
            .playlist_entry(11, 1, 2)
            .playlist_entry(12, 2, 1);
        b.history(1, "HISTORY 001")
            .history_entry(1, 2, 1)
            .history_entry(1, 1, 2);
        let db = Database::parse(&b.build()).unwrap();
        assert_eq!(db.playlists.len(), 3);
        let berlin = db.playlists.iter().find(|p| p.id == 11).unwrap();
        assert_eq!(
            (
                berlin.parent_id,
                berlin.sort_order,
                berlin.is_folder,
                berlin.name.as_str()
            ),
            (10, 1, false, "Berlin")
        );
        assert!(db.playlists.iter().find(|p| p.id == 10).unwrap().is_folder);
        assert_eq!(
            db.playlists.iter().find(|p| p.id == 12).unwrap().name,
            "Ünïcödé Warmup"
        );
        let mut berlin_tracks: Vec<_> = db
            .playlist_entries
            .iter()
            .filter(|e| e.list_id == 11)
            .collect();
        berlin_tracks.sort_by_key(|e| e.index);
        assert_eq!(
            berlin_tracks.iter().map(|e| e.track_id).collect::<Vec<_>>(),
            vec![3, 1]
        );
        assert_eq!(
            db.histories,
            vec![HistoryRow {
                id: 1,
                name: "HISTORY 001".into()
            }]
        );
        assert_eq!(db.history_entries.len(), 2);
        assert_eq!(
            db.history_entries[0],
            EntryRow {
                list_id: 1,
                track_id: 2,
                index: 1
            }
        );
        let t = &db.tracks[&2];
        assert_eq!(
            (
                t.filename.as_str(),
                t.file_path.as_str(),
                t.file_size,
                t.play_count
            ),
            ("track2.mp3", "/Contents/track2.mp3", 2000, 2)
        );
        assert_eq!(t.mix_name, "Extended Mix");
    }

    #[test]
    fn rejects_garbage() {
        assert!(Database::parse(&[0u8; 16]).is_err());
        assert!(Database::parse(b"not a database at all, just some text").is_err());
    }
}
