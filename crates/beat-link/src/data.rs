//! Track data: metadata, beat grids, cue lists, waveforms, song structure (phrases),
//! artwork and track signatures. Ports of the classes in
//! `org.deepsymmetry.beatlink.data` that describe tracks, plus the subset of the
//! rekordbox ANLZ format (from crate-digger's `rekordbox_anlz.ksy`) that they use.

use crate::dbserver::{item, Message};
use crate::packets::{TrackSourceSlot, TrackType};
use crate::util::{
    bytes_to_number, bytes_to_number_le, half_frame_to_time, time_to_half_frame,
    time_to_half_frame_rounded,
};
use serde::{Deserialize, Serialize};

/// Identifies a slot on a particular player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct SlotReference {
    pub player: u8,
    pub slot: TrackSourceSlotKey,
}

/// A hashable, orderable wrapper for track source slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct TrackSourceSlotKey(pub u8);

impl From<TrackSourceSlot> for TrackSourceSlotKey {
    fn from(s: TrackSourceSlot) -> Self {
        TrackSourceSlotKey(s.protocol_value())
    }
}

impl TrackSourceSlotKey {
    pub fn slot(self) -> TrackSourceSlot {
        TrackSourceSlot::from_protocol(self.0)
    }
}

/// Uniquely identifies a track: where it came from, and its id there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct DataReference {
    pub player: u8,
    pub slot: TrackSourceSlotKey,
    pub rekordbox_id: u32,
    pub track_type: u8,
}

impl DataReference {
    pub fn new(
        player: u8,
        slot: TrackSourceSlot,
        rekordbox_id: u32,
        track_type: TrackType,
    ) -> Self {
        DataReference {
            player,
            slot: slot.into(),
            rekordbox_id,
            track_type: track_type.protocol_value(),
        }
    }
    pub fn slot(&self) -> TrackSourceSlot {
        self.slot.slot()
    }
    pub fn track_type(&self) -> TrackType {
        TrackType::from_protocol(self.track_type)
    }
}

/// A metadata value that also has a database id (artist, album, genre...).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct SearchableItem {
    pub id: u32,
    pub label: String,
}

/// A track color label.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct ColorItem {
    pub id: u32,
    pub label: String,
}

impl ColorItem {
    /// The RGB color rekordbox uses for a color id.
    pub fn color_for_id(id: u32) -> Option<(u8, u8, u8)> {
        match id {
            1 => Some((0xf8, 0x70, 0xf8)), // pink
            2 => Some((0xf8, 0x70, 0x70)), // red
            3 => Some((0xf8, 0xa0, 0x30)), // orange
            4 => Some((0xf8, 0xe3, 0x31)), // yellow
            5 => Some((0x10, 0xb1, 0x76)), // green
            6 => Some((0x48, 0xe7, 0xf8)), // aqua
            7 => Some((0x30, 0x90, 0xf8)), // blue
            8 => Some((0x90, 0x60, 0xf8)), // purple
            _ => None,
        }
    }
    /// The name of the color for an id.
    pub fn name_for_id(id: u32) -> &'static str {
        match id {
            1 => "Pink",
            2 => "Red",
            3 => "Orange",
            4 => "Yellow",
            5 => "Green",
            6 => "Aqua",
            7 => "Blue",
            8 => "Purple",
            _ => "No Color",
        }
    }
}

/// Metadata about a track, as served by a player's dbserver.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TrackMetadata {
    pub title: String,
    pub artist: Option<SearchableItem>,
    pub original_artist: Option<SearchableItem>,
    pub remixer: Option<SearchableItem>,
    pub album: Option<SearchableItem>,
    pub label: Option<SearchableItem>,
    pub genre: Option<SearchableItem>,
    pub key: Option<SearchableItem>,
    pub color: Option<ColorItem>,
    pub comment: String,
    pub date_added: String,
    /// Track length in seconds.
    pub duration: u32,
    /// Starting tempo times 100.
    pub tempo: u32,
    pub rating: u32,
    pub year: u32,
    pub bit_rate: u32,
    pub artwork_id: u32,
    #[serde(skip)]
    pub cue_list: Option<CueList>,
}

fn searchable(m: &Message) -> Option<SearchableItem> {
    Some(SearchableItem {
        id: m.number_arg(1)?,
        label: m.string_arg(3)?.to_string(),
    })
}

impl TrackMetadata {
    /// Interpret the rendered menu items returned for a metadata request.
    pub fn from_menu_items(items: &[Message]) -> TrackMetadata {
        let mut md = TrackMetadata::default();
        for m in items {
            let Some(kind) = m.menu_item_type() else {
                continue;
            };
            match kind {
                item::TRACK_TITLE => {
                    md.title = m.string_arg(3).unwrap_or_default().to_string();
                    md.artwork_id = m.number_arg(8).unwrap_or(0);
                }
                item::ARTIST => md.artist = searchable(m),
                item::ORIGINAL_ARTIST => md.original_artist = searchable(m),
                // beat-link falls through from REMIXER to ALBUM_TITLE (a bug); we do not.
                item::REMIXER => md.remixer = searchable(m),
                item::ALBUM_TITLE => md.album = searchable(m),
                item::LABEL => md.label = searchable(m),
                item::DURATION => md.duration = m.number_arg(1).unwrap_or(0),
                item::TEMPO => md.tempo = m.number_arg(1).unwrap_or(0),
                item::COMMENT => md.comment = m.string_arg(3).unwrap_or_default().to_string(),
                item::KEY => md.key = searchable(m),
                item::RATING => md.rating = m.number_arg(1).unwrap_or(0),
                item::COLOR_NONE..=item::COLOR_PURPLE => {
                    md.color = Some(ColorItem {
                        id: m.number_arg(1).unwrap_or(0),
                        label: m.string_arg(3).unwrap_or_default().to_string(),
                    })
                }
                item::GENRE => md.genre = searchable(m),
                item::DATE_ADDED => md.date_added = m.string_arg(3).unwrap_or_default().to_string(),
                item::YEAR => md.year = m.number_arg(1).unwrap_or(0),
                item::BIT_RATE => md.bit_rate = m.number_arg(1).unwrap_or(0),
                other => {
                    log::debug!("Ignoring track metadata item with unknown type 0x{other:04x}")
                }
            }
        }
        md
    }

    pub fn artist_label(&self) -> &str {
        self.artist.as_ref().map(|a| a.label.as_str()).unwrap_or("")
    }
    pub fn starting_tempo(&self) -> f64 {
        f64::from(self.tempo) / 100.0
    }
}

// ---------------------------------------------------------------------------------
// Beat grids
// ---------------------------------------------------------------------------------

/// The beat grid of a track: where each beat falls and its position within the bar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BeatGrid {
    beat_within_bar: Vec<u16>,
    bpm: Vec<u16>,
    time: Vec<u32>,
}

impl BeatGrid {
    /// Build from parallel arrays.
    pub fn new(beat_within_bar: Vec<u16>, bpm: Vec<u16>, time: Vec<u32>) -> Self {
        assert_eq!(beat_within_bar.len(), time.len());
        assert_eq!(bpm.len(), time.len());
        BeatGrid {
            beat_within_bar,
            bpm,
            time,
        }
    }

    /// Parse the little-endian beat grid blob returned by a dbserver BEAT_GRID response.
    pub fn from_dbserver(bytes: &[u8]) -> Self {
        let count = bytes.len().saturating_sub(20) / 16;
        let mut g = BeatGrid {
            beat_within_bar: Vec::with_capacity(count),
            bpm: Vec::with_capacity(count),
            time: Vec::with_capacity(count),
        };
        for i in 0..count {
            let base = 20 + i * 16;
            g.beat_within_bar
                .push(bytes_to_number_le(bytes, base, 2) as u16);
            g.bpm.push(bytes_to_number_le(bytes, base + 2, 2) as u16);
            g.time.push(bytes_to_number_le(bytes, base + 4, 4) as u32);
        }
        g
    }

    /// Parse the body of an ANLZ PQTZ tag.
    pub fn from_anlz(body: &[u8]) -> Option<Self> {
        if body.len() < 12 {
            return None;
        }
        // The count comes from the file: never reserve more beats than the body holds.
        let n = (bytes_to_number(body, 8, 4) as usize).min((body.len() - 12) / 8);
        let mut g = BeatGrid {
            beat_within_bar: Vec::with_capacity(n),
            bpm: Vec::with_capacity(n),
            time: Vec::with_capacity(n),
        };
        for i in 0..n {
            let base = 12 + i * 8;
            if base + 8 > body.len() {
                break;
            }
            g.beat_within_bar
                .push(bytes_to_number(body, base, 2) as u16);
            g.bpm.push(bytes_to_number(body, base + 2, 2) as u16);
            g.time.push(bytes_to_number(body, base + 4, 4) as u32);
        }
        Some(g)
    }

    pub fn beat_count(&self) -> usize {
        self.time.len()
    }

    fn offset(&self, beat: i64) -> usize {
        if beat < 1 {
            0
        } else if beat as usize > self.time.len() {
            self.time.len().saturating_sub(1)
        } else {
            beat as usize - 1
        }
    }

    /// Milliseconds into the track at which a beat (numbered from 1) occurs.
    pub fn time_within_track(&self, beat: i64) -> u64 {
        if beat == 0 || self.time.is_empty() {
            return 0;
        }
        u64::from(self.time[self.offset(beat)])
    }

    /// Position of a beat within its bar (1-4).
    pub fn beat_within_bar(&self, beat: i64) -> u16 {
        if self.time.is_empty() {
            return 0;
        }
        self.beat_within_bar[self.offset(beat)]
    }

    /// Tempo at a beat, times 100.
    pub fn bpm(&self, beat: i64) -> u16 {
        if self.time.is_empty() {
            return 0;
        }
        self.bpm[self.offset(beat)]
    }

    /// The bar number containing a beat (with -1 for a partial first bar).
    pub fn bar_number(&self, beat: i64) -> i64 {
        if self.time.is_empty() {
            return 0;
        }
        let offset = i64::from(self.beat_within_bar(1)) - 1;
        let bar = (offset + self.offset(beat) as i64) / 4;
        if offset == 0 {
            bar + 1
        } else if bar == 0 {
            -1
        } else {
            bar
        }
    }

    /// The beat number at or immediately before a time, with beat-link's conventions:
    /// -1 if before the first beat.
    pub fn find_beat_at_time(&self, ms: u64) -> i64 {
        match self.time.binary_search(&(ms as u32)) {
            Ok(i) => i as i64 + 1,
            Err(0) => -1,
            Err(i) => i as i64,
        }
    }
}

// ---------------------------------------------------------------------------------
// Cue lists
// ---------------------------------------------------------------------------------

/// A memory point, loop or hot cue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CueEntry {
    /// 0 for memory points, otherwise the hot cue number (1 = A).
    pub hot_cue_number: u8,
    pub is_loop: bool,
    /// Position in half-frames.
    pub cue_position: i64,
    /// Time in milliseconds.
    pub cue_time: i64,
    pub loop_position: i64,
    pub loop_time: i64,
    pub comment: String,
    /// Memory point color id (0 = none).
    pub color_id: u8,
    pub embedded_color: Option<(u8, u8, u8)>,
    pub rekordbox_color: Option<(u8, u8, u8)>,
}

impl CueEntry {
    /// The label rekordbox would show for this cue.
    pub fn description(&self) -> String {
        let kind = if self.hot_cue_number > 0 {
            format!(
                "Hot {} {}",
                if self.is_loop { "Loop" } else { "Cue" },
                (b'@' + self.hot_cue_number) as char
            )
        } else if self.is_loop {
            "Loop".into()
        } else {
            "Memory".into()
        };
        if self.comment.is_empty() {
            kind
        } else {
            format!("{kind}: {}", self.comment)
        }
    }

    /// The display color for the cue.
    pub fn color(&self) -> (u8, u8, u8) {
        if self.hot_cue_number == 0 {
            if let Some(c) = ColorItem::color_for_id(u32::from(self.color_id)) {
                return c;
            }
        } else if let Some(c) = self.rekordbox_color.or(self.embedded_color) {
            return c;
        }
        if self.hot_cue_number > 0 {
            (0, 255, 0)
        } else if self.is_loop {
            (255, 200, 0)
        } else {
            (255, 0, 0)
        }
    }
}

/// The cues of a track, sorted by position.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct CueList {
    pub entries: Vec<CueEntry>,
}

/// The rekordbox hot cue color palette (color code → RGB).
pub fn rekordbox_color(code: u8) -> Option<(u8, u8, u8)> {
    const TABLE: [(u8, u8, u8); 0x3e] = [
        (0x30, 0x5a, 0xff),
        (0x50, 0x73, 0xff),
        (0x50, 0x8c, 0xff),
        (0x50, 0xa0, 0xff),
        (0x50, 0xb4, 0xff),
        (0x50, 0xb0, 0xf2),
        (0x50, 0xae, 0xe8),
        (0x45, 0xac, 0xdb),
        (0x00, 0xe0, 0xff),
        (0x19, 0xda, 0xf0),
        (0x32, 0xd2, 0xe6),
        (0x21, 0xb4, 0xb9),
        (0x20, 0xaa, 0xa0),
        (0x1f, 0xa3, 0x92),
        (0x19, 0xa0, 0x8c),
        (0x14, 0xa5, 0x84),
        (0x14, 0xaa, 0x7d),
        (0x10, 0xb1, 0x76),
        (0x30, 0xd2, 0x6e),
        (0x37, 0xde, 0x5a),
        (0x3c, 0xeb, 0x50),
        (0x28, 0xe2, 0x14),
        (0x7d, 0xc1, 0x3d),
        (0x8c, 0xc8, 0x32),
        (0x9b, 0xd7, 0x23),
        (0xa5, 0xe1, 0x16),
        (0xa5, 0xdc, 0x0a),
        (0xaa, 0xd2, 0x08),
        (0xb4, 0xc8, 0x05),
        (0xb4, 0xbe, 0x04),
        (0xba, 0xb4, 0x04),
        (0xc3, 0xaf, 0x04),
        (0xe1, 0xaa, 0x00),
        (0xff, 0xa0, 0x00),
        (0xff, 0x96, 0x00),
        (0xff, 0x8c, 0x00),
        (0xff, 0x75, 0x00),
        (0xe0, 0x64, 0x1b),
        (0xe0, 0x46, 0x1e),
        (0xe0, 0x30, 0x1e),
        (0xe0, 0x28, 0x23),
        (0xe6, 0x28, 0x28),
        (0xff, 0x37, 0x6f),
        (0xff, 0x2d, 0x6f),
        (0xff, 0x12, 0x7b),
        (0xf5, 0x1e, 0x8c),
        (0xeb, 0x2d, 0xa0),
        (0xe6, 0x37, 0xb4),
        (0xde, 0x44, 0xcf),
        (0xde, 0x44, 0x8d),
        (0xe6, 0x30, 0xb4),
        (0xe6, 0x19, 0xdc),
        (0xe6, 0x00, 0xff),
        (0xdc, 0x00, 0xff),
        (0xcc, 0x00, 0xff),
        (0xb4, 0x32, 0xff),
        (0xb9, 0x3c, 0xff),
        (0xc5, 0x42, 0xff),
        (0xaa, 0x5a, 0xff),
        (0xaa, 0x72, 0xff),
        (0x82, 0x72, 0xff),
        (0x64, 0x73, 0xff),
    ];
    if code == 0 || code as usize > TABLE.len() {
        None
    } else {
        Some(TABLE[code as usize - 1])
    }
}

impl CueList {
    fn sorted(mut entries: Vec<CueEntry>) -> CueList {
        entries.sort_by(|a, b| {
            a.cue_position
                .cmp(&b.cue_position)
                .then(a.hot_cue_number.cmp(&b.hot_cue_number))
        });
        CueList { entries }
    }

    /// Parse the extended (nxs2) cue list returned by a CUE_LIST_EXT response.
    pub fn from_nxs2_message(m: &Message) -> CueList {
        let bytes = m.binary_arg(3).unwrap_or_default();
        let count = m.number_arg(4).unwrap_or(0) as usize;
        let mut entries = Vec::new();
        let mut offset = 0usize;
        let byte = |i: usize| bytes.get(i).copied().unwrap_or(0);
        for _ in 0..count {
            if offset + 0x14 > bytes.len() {
                break;
            }
            let size = bytes_to_number_le(bytes, offset, 4) as usize;
            if size == 0 {
                break;
            }
            let cue_flag = byte(offset + 6);
            let hot = byte(offset + 4);
            if cue_flag != 0 || hot != 0 {
                // Java rounds (`timeToHalfFrameRounded`); truncating put cues up to a
                // whole half-frame early.
                let position =
                    time_to_half_frame_rounded(bytes_to_number_le(bytes, offset + 12, 4) as i64);
                let mut comment = String::new();
                let mut comment_size = 0usize;
                if size > 0x49 && offset + 0x4a <= bytes.len() {
                    comment_size = bytes_to_number_le(bytes, offset + 0x48, 2) as usize;
                }
                if comment_size > 2 && offset + 0x4a + comment_size - 2 <= bytes.len() {
                    let raw = &bytes[offset + 0x4a..offset + 0x4a + comment_size - 2];
                    let units: Vec<u16> = raw
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    comment = String::from_utf16_lossy(&units).trim().to_string();
                }
                let end = if cue_flag == 2 {
                    Some(time_to_half_frame_rounded(
                        bytes_to_number_le(bytes, offset + 16, 4) as i64,
                    ))
                } else {
                    None
                };
                let (rekordbox_color, embedded_color, color_id) = if hot == 0 {
                    (None, None, byte(offset + 0x22))
                } else {
                    let base = offset + comment_size + 0x4e;
                    let (r, g, b) = (byte(base + 1), byte(base + 2), byte(base + 3));
                    (
                        rekordbox_color(byte(base)),
                        if r == 0 && g == 0 && b == 0 {
                            None
                        } else {
                            Some((r, g, b))
                        },
                        0,
                    )
                };
                entries.push(CueEntry {
                    hot_cue_number: hot,
                    is_loop: end.is_some(),
                    cue_position: position,
                    cue_time: half_frame_to_time(position),
                    loop_position: end.unwrap_or(0),
                    loop_time: end.map(half_frame_to_time).unwrap_or(0),
                    comment,
                    color_id,
                    embedded_color,
                    rekordbox_color,
                });
            }
            offset += size;
        }
        CueList::sorted(entries)
    }

    /// Parse the older (nexus) cue list returned by a CUE_LIST response. Each
    /// 36-byte entry holds a loop flag, a cue flag and the hot cue number in its
    /// first three bytes; an entry with neither a cue flag nor a hot cue number
    /// is an empty slot (beat-link's `CueList.parseNexusEntries`).
    pub fn from_nexus_message(m: &Message) -> CueList {
        let bytes = m.binary_arg(3).unwrap_or_default();
        let mut entries = Vec::new();
        for chunk in bytes.chunks_exact(36) {
            let (loop_flag, cue_flag, hot) = (chunk[0], chunk[1], chunk[2]);
            if cue_flag != 0 || hot != 0 {
                let is_loop = loop_flag != 0;
                let position = bytes_to_number_le(chunk, 12, 4) as i64;
                let end = bytes_to_number_le(chunk, 16, 4) as i64;
                entries.push(CueEntry {
                    hot_cue_number: hot,
                    is_loop,
                    cue_position: position,
                    cue_time: half_frame_to_time(position),
                    loop_position: if is_loop { end } else { 0 },
                    loop_time: if is_loop { half_frame_to_time(end) } else { 0 },
                    comment: String::new(),
                    color_id: 0,
                    embedded_color: None,
                    rekordbox_color: None,
                });
            }
        }
        CueList::sorted(entries)
    }

    /// Parse the body of an ANLZ `PCOB` (cue list) tag (the bytes after the 12-byte
    /// section header); call once per tag and merge.
    pub fn from_anlz_pcob(body: &[u8]) -> CueList {
        let mut entries = Vec::new();
        if body.len() < 12 {
            return CueList::default();
        }
        let count = bytes_to_number(body, 6, 2) as usize;
        let mut pos = 12;
        for _ in 0..count {
            // The entry is read up to its loop time at 0x24..0x28.
            if pos + 0x28 > body.len() || &body[pos..pos + 4] != b"PCPT" {
                break;
            }
            let len_entry = bytes_to_number(body, pos + 8, 4) as usize;
            let hot = bytes_to_number(body, pos + 12, 4) as u8;
            let kind = body[pos + 28];
            let time = bytes_to_number(body, pos + 32, 4) as i64;
            let loop_time = bytes_to_number(body, pos + 36, 4) as i64;
            {
                let is_loop = kind == 2;
                entries.push(CueEntry {
                    hot_cue_number: hot,
                    is_loop,
                    cue_position: time_to_half_frame(time),
                    cue_time: time,
                    loop_position: if is_loop {
                        time_to_half_frame(loop_time)
                    } else {
                        0
                    },
                    loop_time: if is_loop { loop_time } else { 0 },
                    comment: String::new(),
                    color_id: 0,
                    embedded_color: None,
                    rekordbox_color: None,
                });
            }
            pos += len_entry.max(0x24);
        }
        CueList::sorted(entries)
    }

    /// Parse the body of an ANLZ `PCO2` (extended cue list) tag, which adds comments
    /// and colors.
    pub fn from_anlz_pco2(body: &[u8]) -> CueList {
        let mut entries = Vec::new();
        if body.len() < 8 {
            return CueList::default();
        }
        let count = bytes_to_number(body, 4, 2) as usize;
        let mut pos = 8;
        for _ in 0..count {
            if pos + 0x2c > body.len() || &body[pos..pos + 4] != b"PCP2" {
                break;
            }
            let len_entry = (bytes_to_number(body, pos + 8, 4) as usize).max(0x2c);
            let e = &body[pos..(pos + len_entry).min(body.len())];
            let hot = bytes_to_number(e, 12, 4) as u8;
            let kind = e[16];
            let time = bytes_to_number(e, 20, 4) as i64;
            let loop_time = bytes_to_number(e, 24, 4) as i64;
            let color_id = e[28];
            let mut comment = String::new();
            let mut len_comment = 0usize;
            if len_entry > 43 && e.len() >= 44 {
                len_comment = bytes_to_number(e, 40, 4) as usize;
                if let Some(raw) = e.get(44..44 + len_comment) {
                    let units: Vec<u16> = raw
                        .chunks_exact(2)
                        .map(|c| u16::from_be_bytes([c[0], c[1]]))
                        .collect();
                    comment = String::from_utf16_lossy(&units)
                        .trim_end_matches('\0')
                        .trim()
                        .to_string();
                }
            }
            let byte = |i: usize| e.get(44 + len_comment + i).copied().unwrap_or(0);
            let (code, r, g, b) = (byte(0), byte(1), byte(2), byte(3));
            let is_loop = kind == 2;
            entries.push(CueEntry {
                hot_cue_number: hot,
                is_loop,
                cue_position: time_to_half_frame(time),
                cue_time: time,
                loop_position: if is_loop {
                    time_to_half_frame(loop_time)
                } else {
                    0
                },
                loop_time: if is_loop { loop_time } else { 0 },
                comment,
                color_id: if hot == 0 { color_id } else { 0 },
                embedded_color: if hot != 0 && (r, g, b) != (0, 0, 0) {
                    Some((r, g, b))
                } else {
                    None
                },
                rekordbox_color: if hot != 0 {
                    rekordbox_color(code)
                } else {
                    None
                },
            });
            pos += len_entry;
        }
        CueList::sorted(entries)
    }

    /// Build the cue list from the sections of an analysis file, preferring the
    /// extended (`PCO2`) tags as beat-link does.
    pub fn from_anlz_sections(sections: &[AnlzSection]) -> Option<CueList> {
        let extended: Vec<&AnlzSection> = sections.iter().filter(|s| s.fourcc == "PCO2").collect();
        let basic: Vec<&AnlzSection> = sections.iter().filter(|s| s.fourcc == "PCOB").collect();
        if extended.is_empty() && basic.is_empty() {
            return None;
        }
        let mut list = CueList::default();
        if extended.is_empty() {
            for s in basic {
                list = list.merged(CueList::from_anlz_pcob(&s.body));
            }
        } else {
            for s in extended {
                list = list.merged(CueList::from_anlz_pco2(&s.body));
            }
        }
        Some(list)
    }

    /// Merge two cue lists (e.g. memory points and hot cues).
    pub fn merged(mut self, other: CueList) -> CueList {
        self.entries.extend(other.entries);
        CueList::sorted(self.entries)
    }

    /// The first cue at or after `ms`.
    pub fn next_cue_after(&self, ms: i64) -> Option<&CueEntry> {
        self.entries.iter().find(|e| e.cue_time >= ms)
    }
    /// The last cue before `ms`.
    pub fn previous_cue_before(&self, ms: i64) -> Option<&CueEntry> {
        self.entries.iter().rev().find(|e| e.cue_time < ms)
    }
}

// ---------------------------------------------------------------------------------
// Waveforms
// ---------------------------------------------------------------------------------

/// How waveform data is encoded, which is also the WAVEFORM COLOR setting that
/// decides how a player draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WaveformStyle {
    Blue,
    Rgb,
    ThreeBand,
}

impl WaveformStyle {
    /// Every style, in the order players list them.
    pub const ALL: [WaveformStyle; 3] = [
        WaveformStyle::Blue,
        WaveformStyle::Rgb,
        WaveformStyle::ThreeBand,
    ];

    /// The name players give the style.
    pub fn label(self) -> &'static str {
        match self {
            WaveformStyle::Blue => "Blue",
            WaveformStyle::Rgb => "RGB",
            WaveformStyle::ThreeBand => "3-Band",
        }
    }

    /// The styles to use when this one is wanted, best first (beat-link's
    /// `OpusProvider` order).
    pub fn fallback_order(self) -> [WaveformStyle; 3] {
        match self {
            WaveformStyle::Blue => [
                WaveformStyle::Blue,
                WaveformStyle::Rgb,
                WaveformStyle::ThreeBand,
            ],
            WaveformStyle::Rgb => [
                WaveformStyle::Rgb,
                WaveformStyle::ThreeBand,
                WaveformStyle::Blue,
            ],
            WaveformStyle::ThreeBand => [
                WaveformStyle::ThreeBand,
                WaveformStyle::Rgb,
                WaveformStyle::Blue,
            ],
        }
    }
}

/// One bar of a waveform column: centered on the middle line, reaching `reach`
/// (0.0 to 1.0 of half the waveform's height) either side of it, in `color`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WaveformBar {
    pub reach: f32,
    pub color: (u8, u8, u8),
}

/// How a player draws one column of a waveform: up to three bars, outside in.
/// Each is drawn over the last, so every point ends up in the color of exactly
/// the frequency bands that reach it. Unused bars have zero reach, and a silent
/// column has none at all; players draw a one-pixel line through silence in
/// [`WAVE_SILENCE`].
pub type WaveformBars = [WaveformBar; 3];

// rekordbox's waveform colors, which players share. These are rbxport's values,
// sampled from rekordbox (mixxxdj/mixxx#12326) and checked against its own
// captures. 3-Band columns are painted by which bands reach a point:
/// the low band alone (blue),
pub const WAVE_LOW: (u8, u8, u8) = (0x00, 0x55, 0xe1);
/// the mid band alone (amber),
pub const WAVE_MID: (u8, u8, u8) = (0xff, 0xa6, 0x00);
/// the high band alone (white),
pub const WAVE_HIGH: (u8, u8, u8) = (0xff, 0xff, 0xff);
/// low and mid (brown),
pub const WAVE_LOW_MID: (u8, u8, u8) = (0xb4, 0x69, 0x0a);
/// low and high (pale blue),
pub const WAVE_LOW_HIGH: (u8, u8, u8) = (0xd2, 0xdc, 0xfa);
/// mid and high (pale amber),
pub const WAVE_MID_HIGH: (u8, u8, u8) = (0xff, 0xf0, 0xd7);
/// and all three (the cream core).
pub const WAVE_ALL: (u8, u8, u8) = (0xf5, 0xeb, 0xd7);
/// The one-pixel line players draw through silence.
pub const WAVE_SILENCE: (u8, u8, u8) = WAVE_LOW_HIGH;

const BAND_LOW: u8 = 1;
const BAND_MID: u8 = 2;
const BAND_HIGH: u8 = 4;

/// The color of a point reached by a combination of 3-Band bands.
fn band_color(combination: u8) -> (u8, u8, u8) {
    [
        WAVE_LOW,
        WAVE_LOW,
        WAVE_MID,
        WAVE_LOW_MID,
        WAVE_HIGH,
        WAVE_LOW_HIGH,
        WAVE_MID_HIGH,
        WAVE_ALL,
    ][usize::from(combination & 7)]
}

/// The full scale of a 3-Band level, in both the preview (`PWV6`) and the
/// detail (`PWV7`): seven bits.
const BAND_FULL_SCALE: f32 = 127.0;

/// A 3-Band column: each band's reach, furthest first, in the color of every
/// band that reaches that far, so the low band alone shows blue at the edge and
/// all three overlap in cream at the core. Bands that reach equally share a bar.
fn band_bars([low, mid, high]: [f32; 3]) -> WaveformBars {
    let reach = |level: f32| level.clamp(0.0, BAND_FULL_SCALE) / BAND_FULL_SCALE;
    let mut reaches = [
        (reach(low), BAND_LOW),
        (reach(mid), BAND_MID),
        (reach(high), BAND_HIGH),
    ];
    reaches.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut bars = WaveformBars::default();
    let (mut count, mut combination) = (0, 0);
    for (reach, band) in reaches.into_iter().take_while(|(r, _)| *r > 0.0) {
        combination |= band;
        if count > 0 && bars[count - 1].reach == reach {
            bars[count - 1].color = band_color(combination);
        } else {
            bars[count] = WaveformBar {
                reach,
                color: band_color(combination),
            };
            count += 1;
        }
    }
    bars
}

/// A single-color column (Blue and RGB) `height` (0.0 to 1.0) tall.
fn single_bar(height: f32, color: (u8, u8, u8)) -> WaveformBars {
    let mut bars = WaveformBars::default();
    if height > 0.0 {
        bars[0] = WaveformBar {
            reach: height.min(1.0),
            color,
        };
    }
    bars
}

/// A Blue column's color: from blue to cream as its whiteness (0-7) rises.
fn blue_color(whiteness: u8) -> (u8, u8, u8) {
    let t = f32::from(whiteness.min(7)) / 7.0;
    let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
    (
        mix(WAVE_LOW.0, WAVE_ALL.0),
        mix(WAVE_LOW.1, WAVE_ALL.1),
        mix(WAVE_LOW.2, WAVE_ALL.2),
    )
}

/// An RGB column's color from its red, green and blue channels (the low, mid
/// and high bands), whatever their scale: the strongest at full brightness and
/// the others in proportion, so quiet columns are as vivid as loud ones.
fn channel_color(red: u16, green: u16, blue: u16) -> (u8, u8, u8) {
    let peak = f32::from(red.max(green).max(blue));
    if peak == 0.0 {
        return (0, 0, 0);
    }
    let scale = |channel: u16| (f32::from(channel) * 255.0 / peak).round() as u8;
    (scale(red), scale(green), scale(blue))
}

/// One stored waveform column, ready to draw.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Column {
    /// A 3-Band column's low, mid and high levels (0-127).
    Bands([u8; 3]),
    /// A Blue or RGB column: its height (0.0 to 1.0) and color.
    Single(f32, (u8, u8, u8)),
}

impl Column {
    fn bars(self) -> WaveformBars {
        match self {
            Column::Bands(levels) => band_bars(levels.map(f32::from)),
            Column::Single(height, color) => single_bar(height, color),
        }
    }
}

/// The column players draw for a point covering several stored columns: the
/// loudest of each 3-Band level, or the tallest single-color column, so that a
/// transient is not lost when many columns share a point.
fn loudest(columns: impl Iterator<Item = Column>) -> WaveformBars {
    let mut levels: Option<[u8; 3]> = None;
    let mut tallest: Option<(f32, (u8, u8, u8))> = None;
    for column in columns {
        match column {
            Column::Bands(l) => {
                let m = levels.get_or_insert([0; 3]);
                *m = [m[0].max(l[0]), m[1].max(l[1]), m[2].max(l[2])];
            }
            Column::Single(height, color) => {
                if tallest.map_or(true, |(h, _)| height > h) {
                    tallest = Some((height, color));
                }
            }
        }
    }
    match (levels, tallest) {
        (Some(levels), _) => Column::Bands(levels).bars(),
        (None, Some((height, color))) => single_bar(height, color),
        (None, None) => WaveformBars::default(),
    }
}

/// A compact whole-track waveform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaveformPreview {
    pub style: WaveformStyle,
    /// For Blue: pairs of (height 0-31, whiteness 0-7). For Rgb: six bytes per
    /// segment (PWV4): height (0-127), two unknown bytes, then red, green and
    /// blue. For ThreeBand: low, mid and high levels (0-127) per segment (PWV6).
    #[serde(skip)]
    pub data: Vec<u8>,
}

impl WaveformPreview {
    /// Leading junk the dbserver includes before color preview data.
    pub const LEADING_DBSERVER_COLOR_JUNK_BYTES: usize = 28;

    pub fn blue(data: Vec<u8>) -> Self {
        WaveformPreview {
            style: WaveformStyle::Blue,
            data,
        }
    }

    pub fn segment_count(&self) -> usize {
        match self.style {
            WaveformStyle::Blue => self.data.len() / 2,
            WaveformStyle::Rgb => self.data.len() / 6,
            WaveformStyle::ThreeBand => self.data.len() / 3,
        }
    }

    fn column(&self, segment: usize) -> Option<Column> {
        match self.style {
            WaveformStyle::Blue => {
                let pair = self.data.get(segment * 2..segment * 2 + 2)?;
                Some(Column::Single(
                    f32::from(pair[0] & 0x1f) / 31.0,
                    blue_color(pair[1] & 7),
                ))
            }
            WaveformStyle::Rgb => {
                let b = self.data.get(segment * 6..segment * 6 + 6)?;
                Some(Column::Single(
                    f32::from(b[0]) / 127.0,
                    channel_color(b[3].into(), b[4].into(), b[5].into()),
                ))
            }
            WaveformStyle::ThreeBand => {
                let b = self.data.get(segment * 3..segment * 3 + 3)?;
                Some(Column::Bands([b[0], b[1], b[2]]))
            }
        }
    }

    /// The column players draw for a point covering `segments` (rbxport's
    /// drawing, which matches the players'): the loudest of them, centered on
    /// the middle line.
    pub fn bars(&self, segments: std::ops::Range<usize>) -> WaveformBars {
        loudest(segments.map_while(|s| self.column(s)))
    }
}

impl WaveformPreview {
    /// Build a preview from analysis file sections in the preferred style, falling
    /// back to the other styles as beat-link's `OpusProvider` does.
    pub fn from_anlz_sections(
        sections: &[AnlzSection],
        preferred: WaveformStyle,
    ) -> Option<WaveformPreview> {
        preferred
            .fallback_order()
            .into_iter()
            .find_map(|style| Self::from_anlz_style(sections, style))
    }

    /// Build a preview in exactly `style` from analysis file sections, if they have it.
    pub fn from_anlz_style(
        sections: &[AnlzSection],
        style: WaveformStyle,
    ) -> Option<WaveformPreview> {
        match style {
            WaveformStyle::Rgb => {
                let s = sections.iter().find(|s| s.fourcc == "PWV4")?;
                Some(WaveformPreview {
                    style,
                    data: s.waveform_entries()?,
                })
            }
            WaveformStyle::ThreeBand => {
                let s = sections.iter().find(|s| s.fourcc == "PWV6")?;
                Some(WaveformPreview {
                    style,
                    data: s.waveform_entries()?,
                })
            }
            WaveformStyle::Blue => {
                let s = sections.iter().find(|s| s.fourcc == "PWAV")?;
                let len = bytes_to_number(s.body.get(..4)?, 0, 4) as usize;
                let raw = s.body.get(8..8 + len)?;
                if raw.len() < 400 {
                    return None;
                }
                let mut data = Vec::with_capacity(raw.len() * 2);
                for b in raw {
                    data.push(b & 0x1f);
                    data.push((b >> 5) & 7);
                }
                Some(WaveformPreview { style, data })
            }
        }
    }
}

/// A scrolling waveform with 150 segments per second of audio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaveformDetail {
    pub style: WaveformStyle,
    #[serde(skip)]
    pub data: Vec<u8>,
}

impl WaveformDetail {
    pub const LEADING_DBSERVER_JUNK_BYTES: usize = 19;

    pub fn frame_count(&self) -> usize {
        match self.style {
            WaveformStyle::Blue => self.data.len(),
            WaveformStyle::Rgb => self.data.len() / 2,
            WaveformStyle::ThreeBand => self.data.len() / 3,
        }
    }

    /// Build a detail waveform from analysis file sections in the preferred style,
    /// falling back to the other styles.
    pub fn from_anlz_sections(
        sections: &[AnlzSection],
        preferred: WaveformStyle,
    ) -> Option<WaveformDetail> {
        preferred
            .fallback_order()
            .into_iter()
            .find_map(|style| Self::from_anlz_style(sections, style))
    }

    /// Build a detail waveform in exactly `style` from analysis file sections.
    pub fn from_anlz_style(
        sections: &[AnlzSection],
        style: WaveformStyle,
    ) -> Option<WaveformDetail> {
        let tag = match style {
            WaveformStyle::Blue => "PWV3",
            WaveformStyle::Rgb => "PWV5",
            WaveformStyle::ThreeBand => "PWV7",
        };
        let s = sections.iter().find(|s| s.fourcc == tag)?;
        Some(WaveformDetail {
            style,
            data: s.waveform_entries()?,
        })
    }

    /// Track length implied by the waveform, in milliseconds.
    pub fn total_time(&self) -> i64 {
        half_frame_to_time(self.frame_count() as i64)
    }

    fn column(&self, frame: usize) -> Option<Column> {
        match self.style {
            WaveformStyle::Blue => {
                let b = *self.data.get(frame)?;
                Some(Column::Single(
                    f32::from(b & 0x1f) / 31.0,
                    blue_color(b >> 5),
                ))
            }
            WaveformStyle::Rgb => {
                // rrrg ggbb bhhh hh00. beat-link swaps green and blue here, which
                // makes the detail disagree with the same track's RGB preview.
                let pair = self.data.get(frame * 2..frame * 2 + 2)?;
                let word = u16::from_be_bytes([pair[0], pair[1]]);
                let channel = |shift: u16| (word >> shift) & 7;
                Some(Column::Single(
                    f32::from((word >> 2) & 0x1f) / 31.0,
                    channel_color(channel(13), channel(10), channel(7)),
                ))
            }
            WaveformStyle::ThreeBand => {
                let b = self.data.get(frame * 3..frame * 3 + 3)?;
                Some(Column::Bands([b[0], b[1], b[2]]))
            }
        }
    }

    /// The column players draw for a point covering `frames` (rbxport's
    /// drawing, which matches the players'): the loudest of them, centered on
    /// the middle line.
    pub fn bars(&self, frames: std::ops::Range<usize>) -> WaveformBars {
        loudest(frames.map_while(|f| self.column(f)))
    }

    /// The column at a fractional `frame`, for points narrower than a frame.
    /// 3-Band levels are interpolated toward the next frame, except at a sharp
    /// attack, which stays vertical instead of ramping up early (rbxport's rule).
    pub fn bars_at(&self, frame: f64) -> WaveformBars {
        if frame < 0.0 {
            return WaveformBars::default();
        }
        let first = frame.floor() as usize;
        let Some(Column::Bands(a)) = self.column(first) else {
            return self.column(first).map(Column::bars).unwrap_or_default();
        };
        let Some(Column::Bands(b)) = self.column(first + 1) else {
            return Column::Bands(a).bars();
        };
        let fraction = (frame - frame.floor()) as f32;
        let level = |a: u8, b: u8| {
            let sharp_attack = (a == 0 && b > 0)
                || (b >= a.saturating_add(16) && u16::from(b) >= u16::from(a) * 2);
            if sharp_attack {
                f32::from(a)
            } else {
                f32::from(a) + (f32::from(b) - f32::from(a)) * fraction
            }
        };
        band_bars([level(a[0], b[0]), level(a[1], b[1]), level(a[2], b[2])])
    }
}

// ---------------------------------------------------------------------------------
// ANLZ tags and song structure
// ---------------------------------------------------------------------------------

/// A tagged section of a rekordbox analysis file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnlzSection {
    pub fourcc: String,
    pub len_header: u32,
    /// The bytes after the 12-byte common header.
    pub body: Vec<u8>,
}

impl AnlzSection {
    /// Parse a tagged section starting at the beginning of `bytes`.
    pub fn parse(bytes: &[u8]) -> Option<(AnlzSection, usize)> {
        if bytes.len() < 12 {
            return None;
        }
        let fourcc = String::from_utf8_lossy(&bytes[0..4]).into_owned();
        let len_header = bytes_to_number(bytes, 4, 4) as u32;
        let len_tag = bytes_to_number(bytes, 8, 4) as usize;
        if len_tag < 12 || len_tag > bytes.len() {
            return None;
        }
        Some((
            AnlzSection {
                fourcc,
                len_header,
                body: bytes[12..len_tag].to_vec(),
            },
            len_tag,
        ))
    }

    /// Parse every tagged section of a complete ANLZ file.
    pub fn parse_file(bytes: &[u8]) -> Vec<AnlzSection> {
        let mut result = Vec::new();
        if bytes.len() < 12 || &bytes[0..4] != b"PMAI" {
            return result;
        }
        let mut pos = bytes_to_number(bytes, 4, 4) as usize;
        while pos < bytes.len() {
            match AnlzSection::parse(&bytes[pos..]) {
                Some((s, len)) => {
                    result.push(s);
                    pos += len;
                }
                None => break,
            }
        }
        result
    }

    /// The first section with a four-character tag.
    pub fn find<'a>(sections: &'a [AnlzSection], fourcc: &str) -> Option<&'a AnlzSection> {
        sections.iter().find(|s| s.fourcc == fourcc)
    }

    /// The entries of a waveform tag (PWV3/4/5/6/7) whose header has len_entry_bytes,
    /// len_entries, and one unknown u4 before the data.
    pub fn waveform_entries(&self) -> Option<Vec<u8>> {
        if self.body.len() < 12 {
            return None;
        }
        let entry_bytes = bytes_to_number(&self.body, 0, 4) as usize;
        let entries = bytes_to_number(&self.body, 4, 4) as usize;
        let start = if self.fourcc == "PWV6" { 8 } else { 12 };
        let end = start + entry_bytes * entries;
        self.body
            .get(start..end.min(self.body.len()))
            .map(|s| s.to_vec())
    }
}

/// The overall mood of a track's phrase analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TrackMood {
    High,
    Mid,
    Low,
    Unknown,
}

/// One phrase in a song structure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Phrase {
    pub index: u16,
    /// First beat of the phrase.
    pub beat: u16,
    /// Raw phrase kind id (interpretation depends on mood).
    pub kind: u16,
    pub k1: u8,
    pub k2: u8,
    pub k3: u8,
    pub b: u8,
    pub beat2: u16,
    pub beat3: u16,
    pub beat4: u16,
    pub fill: u8,
    pub beat_fill: u16,
}

/// Phrase analysis for a track (from the PSSI tag).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SongStructure {
    pub mood: TrackMood,
    pub end_beat: u16,
    pub bank: u8,
    pub phrases: Vec<Phrase>,
}

impl SongStructure {
    /// Parse a PSSI tag body, unmasking it if necessary.
    pub fn from_pssi(body: &[u8]) -> Option<SongStructure> {
        if body.len() < 6 + 14 {
            return None;
        }
        let entry_bytes = bytes_to_number(body, 0, 4) as usize;
        let count = bytes_to_number(body, 4, 2) as usize;
        let mut rest = body[6..].to_vec();
        let raw_mood = bytes_to_number(&rest, 0, 2);
        if raw_mood > 20 {
            let c = count as u8;
            let mask: Vec<u8> = [
                0xCB, 0xE1, 0xEE, 0xFA, 0xE5, 0xEE, 0xAD, 0xEE, 0xE9, 0xD2, 0xE9, 0xEB, 0xE1, 0xE9,
                0xF3, 0xE8, 0xE9, 0xF4, 0xE1u8,
            ]
            .iter()
            .map(|b| b.wrapping_add(c))
            .collect();
            for (i, b) in rest.iter_mut().enumerate() {
                *b ^= mask[i % mask.len()];
            }
        }
        let mood = match bytes_to_number(&rest, 0, 2) {
            1 => TrackMood::High,
            2 => TrackMood::Mid,
            3 => TrackMood::Low,
            _ => TrackMood::Unknown,
        };
        let end_beat = bytes_to_number(&rest, 8, 2) as u16;
        let bank = rest[12];
        let entry_bytes = if entry_bytes == 0 { 24 } else { entry_bytes };
        let mut phrases = Vec::with_capacity(count);
        for i in 0..count {
            let base = 14 + i * entry_bytes;
            if base + 24 > rest.len() {
                break;
            }
            let e = &rest[base..base + 24];
            phrases.push(Phrase {
                index: bytes_to_number(e, 0, 2) as u16,
                beat: bytes_to_number(e, 2, 2) as u16,
                kind: bytes_to_number(e, 4, 2) as u16,
                k1: e[7],
                k2: e[9],
                b: e[11],
                beat2: bytes_to_number(e, 12, 2) as u16,
                beat3: bytes_to_number(e, 14, 2) as u16,
                beat4: bytes_to_number(e, 16, 2) as u16,
                k3: e[19],
                fill: e[21],
                beat_fill: bytes_to_number(e, 22, 2) as u16,
            });
        }
        Some(SongStructure {
            mood,
            end_beat,
            bank,
            phrases,
        })
    }

    /// Human-readable name of a phrase, following beat-link's `Util.phraseLabel`.
    pub fn phrase_label(&self, p: &Phrase) -> &'static str {
        match self.mood {
            TrackMood::Low => match p.kind {
                1 => "Intro",
                2..=4 => "Verse 1",
                5..=7 => "Verse 2",
                8 => "Bridge",
                9 => "Chorus",
                10 => "Outro",
                _ => "Unknown Low",
            },
            TrackMood::Mid => match p.kind {
                1 => "Intro",
                2 => "Verse 1",
                3 => "Verse 2",
                4 => "Verse 3",
                5 => "Verse 4",
                6 => "Verse 5",
                7 => "Verse 6",
                8 => "Bridge",
                9 => "Chorus",
                10 => "Outro",
                _ => "Unknown Mid",
            },
            TrackMood::High => match p.kind {
                1 => {
                    if p.k1 == 1 {
                        "Intro 1"
                    } else {
                        "Intro 2"
                    }
                }
                2 => {
                    if p.k2 == 0 {
                        if p.k3 == 0 {
                            "Up 1"
                        } else {
                            "Up 2"
                        }
                    } else {
                        "Up 3"
                    }
                }
                3 => "Down",
                5 => {
                    if p.k1 == 1 {
                        "Chorus 1"
                    } else {
                        "Chorus 2"
                    }
                }
                6 => {
                    if p.k1 == 1 {
                        "Outro 1"
                    } else {
                        "Outro 2"
                    }
                }
                _ => "Unknown High",
            },
            TrackMood::Unknown => "Unknown",
        }
    }

    /// The phrase containing a beat, if any.
    pub fn phrase_at_beat(&self, beat: i64) -> Option<(usize, &Phrase)> {
        let mut found = None;
        for (i, p) in self.phrases.iter().enumerate() {
            if i64::from(p.beat) <= beat {
                found = Some((i, p));
            } else {
                break;
            }
        }
        let (i, p) = found?;
        let end = self
            .phrases
            .get(i + 1)
            .map(|n| i64::from(n.beat))
            .unwrap_or(i64::from(self.end_beat));
        if beat < end {
            Some((i, p))
        } else {
            None
        }
    }

    /// The beat at which phrase `i` ends (exclusive).
    pub fn phrase_end(&self, i: usize) -> u16 {
        self.phrases
            .get(i + 1)
            .map(|n| n.beat)
            .unwrap_or(self.end_beat)
    }
}

/// Encode a four-character tag as the byte-reversed integer the dbserver expects.
pub fn fourcc_protocol_number(s: &str) -> u32 {
    let b = s.as_bytes();
    let mut v: u32 = 0;
    for i in (0..4).rev() {
        v = v.wrapping_mul(256);
        if i < b.len() {
            v = v.wrapping_add(u32::from(b[i]));
        }
    }
    v
}

/// Compute a track signature exactly as beat-link's `SignatureFinder` does, so shows
/// created by the Java version still recognize their tracks. `color_detail` must be
/// the RGB (PWV5) waveform detail entries.
pub fn compute_track_signature(
    title: &str,
    artist: Option<&str>,
    duration: u32,
    color_detail: &[u8],
    grid: &BeatGrid,
) -> String {
    let mut h = sha1_smol::Sha1::new();
    h.update(title.as_bytes());
    h.update(&[0]);
    h.update(artist.unwrap_or("[no artist]").as_bytes());
    h.update(&[0]);
    h.update(&duration.to_be_bytes());
    h.update(color_detail);
    for beat in 1..=grid.beat_count() as i64 {
        h.update(&u32::from(grid.beat_within_bar(beat)).to_be_bytes());
        h.update(&(grid.time_within_track(beat) as u32).to_be_bytes());
    }
    h.digest().to_string()
}

/// Builds rekordbox analysis (ANLZ) files. Used by tests, since there are no
/// sample exports available to test against.
#[doc(hidden)]
pub mod anlz_writer {
    /// One tagged section: four-character tag and body (after the 12-byte header).
    pub fn section(fourcc: &str, header_len: u32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(body.len() + 12);
        out.extend_from_slice(fourcc.as_bytes());
        out.extend_from_slice(&header_len.to_be_bytes());
        out.extend_from_slice(&((body.len() + 12) as u32).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    /// A whole file from sections.
    pub fn file(sections: &[Vec<u8>]) -> Vec<u8> {
        let len: usize = 0x1c + sections.iter().map(Vec::len).sum::<usize>();
        let mut out = Vec::with_capacity(len);
        out.extend_from_slice(b"PMAI");
        out.extend_from_slice(&0x1cu32.to_be_bytes());
        out.extend_from_slice(&(len as u32).to_be_bytes());
        out.resize(0x1c, 0);
        for s in sections {
            out.extend_from_slice(s);
        }
        out
    }

    /// A PQTZ beat grid: (beat within bar, tempo x100, time ms) per beat.
    pub fn beat_grid(beats: &[(u16, u16, u32)]) -> Vec<u8> {
        let mut b = vec![0u8; 4];
        b.extend_from_slice(&0x80000u32.to_be_bytes());
        b.extend_from_slice(&(beats.len() as u32).to_be_bytes());
        for (bar, tempo, time) in beats {
            b.extend_from_slice(&bar.to_be_bytes());
            b.extend_from_slice(&tempo.to_be_bytes());
            b.extend_from_slice(&time.to_be_bytes());
        }
        section("PQTZ", 24, &b)
    }

    /// A PCO2 extended cue list: (hot cue number, time ms, loop end ms, comment).
    pub fn extended_cues(hot: bool, cues: &[(u8, u32, Option<u32>, &str)]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&u32::from(hot).to_be_bytes());
        b.extend_from_slice(&(cues.len() as u16).to_be_bytes());
        b.extend_from_slice(&[0, 0]);
        for (number, time, loop_end, comment) in cues {
            let utf16: Vec<u8> = comment
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(|u| u.to_be_bytes())
                .collect();
            let len_entry = 44 + utf16.len() + 4;
            let mut e = Vec::with_capacity(len_entry);
            e.extend_from_slice(b"PCP2");
            e.extend_from_slice(&0x10u32.to_be_bytes());
            e.extend_from_slice(&(len_entry as u32).to_be_bytes());
            e.extend_from_slice(&u32::from(*number).to_be_bytes());
            e.push(if loop_end.is_some() { 2 } else { 1 });
            e.extend_from_slice(&[0, 0x03, 0xe8]);
            e.extend_from_slice(&time.to_be_bytes());
            e.extend_from_slice(&loop_end.unwrap_or(u32::MAX).to_be_bytes());
            e.push(0);
            e.extend_from_slice(&[0; 7]);
            e.extend_from_slice(&[0; 4]);
            e.extend_from_slice(&(utf16.len() as u32).to_be_bytes());
            e.extend_from_slice(&utf16);
            e.extend_from_slice(&[0x2a, 0xff, 0x00, 0x00]);
            b.extend_from_slice(&e);
        }
        section("PCO2", 20, &b)
    }

    /// A waveform tag with a three-u4 header (PWV3/4/5/7).
    pub fn waveform(fourcc: &str, entry_bytes: u32, entries: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&entry_bytes.to_be_bytes());
        b.extend_from_slice(&((entries.len() as u32) / entry_bytes).to_be_bytes());
        b.extend_from_slice(&0u32.to_be_bytes());
        b.extend_from_slice(entries);
        section(fourcc, 24, &b)
    }

    /// A PWAV (blue preview) tag of 400 bytes.
    pub fn blue_preview(data: &[u8; 400]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&400u32.to_be_bytes());
        b.extend_from_slice(&0x10000u32.to_be_bytes());
        b.extend_from_slice(data);
        section("PWAV", 20, &b)
    }

    /// A PWV6 (three-band preview) tag, whose header has only two u4 fields.
    pub fn three_band_preview(entries: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&3u32.to_be_bytes());
        b.extend_from_slice(&((entries.len() as u32) / 3).to_be_bytes());
        b.extend_from_slice(entries);
        section("PWV6", 20, &b)
    }

    /// An unmasked PSSI song structure tag: mood, end beat, (beat, kind) phrases.
    pub fn song_structure(mood: u16, end_beat: u16, phrases: &[(u16, u16)]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&24u32.to_be_bytes());
        b.extend_from_slice(&(phrases.len() as u16).to_be_bytes());
        b.extend_from_slice(&mood.to_be_bytes());
        b.extend_from_slice(&[0; 6]);
        b.extend_from_slice(&end_beat.to_be_bytes());
        b.extend_from_slice(&[0, 0, 1, 0]);
        for (i, (beat, kind)) in phrases.iter().enumerate() {
            let mut e = [0u8; 24];
            e[0..2].copy_from_slice(&((i + 1) as u16).to_be_bytes());
            e[2..4].copy_from_slice(&beat.to_be_bytes());
            e[4..6].copy_from_slice(&kind.to_be_bytes());
            b.extend_from_slice(&e);
        }
        // rekordbox masks the body (everything after len_entries) in exported files.
        let c = phrases.len() as u8;
        let mask: Vec<u8> = [
            0xCB, 0xE1, 0xEE, 0xFA, 0xE5, 0xEE, 0xAD, 0xEE, 0xE9, 0xD2, 0xE9, 0xEB, 0xE1, 0xE9,
            0xF3, 0xE8, 0xE9, 0xF4, 0xE1u8,
        ]
        .iter()
        .map(|m| m.wrapping_add(c))
        .collect();
        for (i, byte) in b[6..].iter_mut().enumerate() {
            *byte ^= mask[i % mask.len()];
        }
        section("PSSI", 32, &b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbserver::{kind, Field};

    fn grid() -> BeatGrid {
        BeatGrid::new(
            vec![1, 2, 3, 4, 1, 2],
            vec![12000; 6],
            vec![100, 600, 1100, 1600, 2100, 2600],
        )
    }

    #[test]
    fn nexus_cue_lists_keep_memory_points_hot_cues_and_loops() {
        let entry = |loop_flag: u8, cue_flag: u8, hot: u8, position: u32, end: u32| {
            let mut e = vec![0u8; 36];
            e[..3].copy_from_slice(&[loop_flag, cue_flag, hot]);
            e[12..16].copy_from_slice(&position.to_le_bytes());
            e[16..20].copy_from_slice(&end.to_le_bytes());
            e
        };
        let bytes = [
            entry(0, 1, 0, 150, 0),
            entry(0, 1, 1, 300, 0),
            entry(1, 1, 0, 450, 600),
            entry(0, 0, 0, 0, 0),
        ]
        .concat();
        let m = Message::new(
            1,
            kind::CUE_LIST,
            vec![
                Field::number(0),
                Field::number(0),
                Field::number(0),
                Field::Binary(bytes),
            ],
        );
        let list = CueList::from_nexus_message(&m);
        let summary: Vec<_> = list
            .entries
            .iter()
            .map(|e| (e.hot_cue_number, e.is_loop, e.cue_time, e.loop_time))
            .collect();
        assert_eq!(
            summary,
            vec![
                (0, false, 1000, 0),
                (1, false, 2000, 0),
                (0, true, 3000, 4000)
            ]
        );
    }

    #[test]
    fn beat_grid_lookup() {
        let g = grid();
        assert_eq!(g.find_beat_at_time(0), -1);
        assert_eq!(g.find_beat_at_time(100), 1);
        assert_eq!(g.find_beat_at_time(700), 2);
        assert_eq!(g.find_beat_at_time(99999), 6);
        assert_eq!(g.time_within_track(3), 1100);
        assert_eq!(g.time_within_track(99), 2600);
        assert_eq!(g.bar_number(5), 2);
    }

    #[test]
    fn dbserver_grid_parse() {
        let mut bytes = vec![0u8; 20];
        for (i, t) in [100u32, 600].iter().enumerate() {
            let mut e = [0u8; 16];
            e[0..2].copy_from_slice(&((i + 1) as u16).to_le_bytes());
            e[2..4].copy_from_slice(&12000u16.to_le_bytes());
            e[4..8].copy_from_slice(&t.to_le_bytes());
            bytes.extend_from_slice(&e);
        }
        let g = BeatGrid::from_dbserver(&bytes);
        assert_eq!(g.beat_count(), 2);
        assert_eq!(g.time_within_track(2), 600);
        assert_eq!(g.beat_within_bar(2), 2);
    }

    #[test]
    fn metadata_items() {
        let item = |t: u32, id: u32, label: &str| {
            Message::new(
                1,
                kind::MENU_ITEM,
                vec![
                    Field::number(0),
                    Field::number(id),
                    Field::number(0),
                    Field::String(label.into()),
                    Field::number(0),
                    Field::String(String::new()),
                    Field::number(t),
                    Field::number(0),
                    Field::number(77),
                ],
            )
        };
        let md = TrackMetadata::from_menu_items(&[
            item(item::TRACK_TITLE, 1, "Song"),
            item(item::ARTIST, 5, "Artist"),
            item(item::REMIXER, 6, "Remixer"),
            item(item::DURATION, 245, ""),
            item(item::TEMPO, 12800, ""),
        ]);
        assert_eq!(md.title, "Song");
        assert_eq!(md.artwork_id, 77);
        assert_eq!(md.artist_label(), "Artist");
        assert_eq!(md.remixer.as_ref().unwrap().label, "Remixer");
        assert!(md.album.is_none());
        assert_eq!(md.duration, 245);
        assert_eq!(md.starting_tempo(), 128.0);
    }

    #[test]
    fn signature_is_stable() {
        let s = compute_track_signature("Title", Some("Artist"), 300, &[1, 2, 3, 4], &grid());
        assert_eq!(s.len(), 40);
        assert_eq!(
            s,
            compute_track_signature("Title", Some("Artist"), 300, &[1, 2, 3, 4], &grid())
        );
        assert_ne!(
            s,
            compute_track_signature("Title", None, 300, &[1, 2, 3, 4], &grid())
        );
    }

    #[test]
    fn anlz_file_decoding() {
        use super::anlz_writer as w;
        let ext = w::file(&[
            w::extended_cues(
                false,
                &[(0, 1500, None, "Drop"), (0, 9000, Some(12000), "")],
            ),
            w::extended_cues(true, &[(1, 500, None, "Hot A")]),
            w::waveform("PWV4", 6, &[1, 2, 3, 40, 10, 5].repeat(1200)),
            w::waveform("PWV5", 2, &[0xe4, 0x7c].repeat(3000)),
            w::song_structure(2, 129, &[(1, 1), (65, 9)]),
        ]);
        let sections = AnlzSection::parse_file(&ext);
        assert_eq!(sections.len(), 5);
        let cues = CueList::from_anlz_sections(&sections).unwrap();
        assert_eq!(cues.entries.len(), 3);
        assert_eq!(cues.entries[0].hot_cue_number, 1);
        assert_eq!(cues.entries[0].comment, "Hot A");
        assert_eq!(cues.entries[0].rekordbox_color, rekordbox_color(0x2a));
        assert_eq!(cues.entries[1].comment, "Drop");
        assert!(cues.entries[2].is_loop);
        assert_eq!(cues.entries[2].loop_time, 12000);
        let preview = WaveformPreview::from_anlz_sections(&sections, WaveformStyle::Rgb).unwrap();
        assert_eq!(preview.style, WaveformStyle::Rgb);
        assert_eq!(preview.segment_count(), 1200);
        assert_eq!(
            preview.bars(0..1)[0],
            WaveformBar {
                reach: 1.0 / 127.0,
                color: (255, 64, 32)
            }
        );
        let detail = WaveformDetail::from_anlz_sections(&sections, WaveformStyle::Rgb).unwrap();
        assert_eq!(detail.frame_count(), 3000);
        assert_eq!(detail.total_time(), 20000);
        let pssi = AnlzSection::find(&sections, "PSSI").unwrap();
        let ss = SongStructure::from_pssi(&pssi.body).unwrap();
        assert_eq!(ss.mood, TrackMood::Mid);
        assert_eq!(ss.phrase_label(&ss.phrases[1]), "Chorus");

        let mut blue = [0u8; 400];
        blue[0] = 0b101_10011;
        let dat = w::file(&[
            w::beat_grid(&[(1, 12800, 100), (2, 12800, 569)]),
            w::blue_preview(&blue),
        ]);
        let sections = AnlzSection::parse_file(&dat);
        let preview = WaveformPreview::from_anlz_sections(&sections, WaveformStyle::Rgb).unwrap();
        assert_eq!(
            preview.style,
            WaveformStyle::Blue,
            "falls back to the blue preview"
        );
        assert_eq!(
            preview.bars(0..1)[0],
            WaveformBar {
                reach: 19.0 / 31.0,
                color: (175, 192, 218)
            }
        );
        let grid =
            BeatGrid::from_anlz(&AnlzSection::find(&sections, "PQTZ").unwrap().body).unwrap();
        assert_eq!(grid.beat_count(), 2);
        assert_eq!(grid.time_within_track(2), 569);
    }

    #[test]
    fn three_band_sections_decode_in_exactly_that_style() {
        use super::anlz_writer as w;
        let two_ex = w::file(&[
            w::three_band_preview(&[100, 40, 200].repeat(1200)),
            w::waveform("PWV7", 3, &[1, 2, 3].repeat(3000)),
        ]);
        let sections = AnlzSection::parse_file(&two_ex);
        let preview =
            WaveformPreview::from_anlz_style(&sections, WaveformStyle::ThreeBand).unwrap();
        assert_eq!(preview.segment_count(), 1200);
        let detail = WaveformDetail::from_anlz_style(&sections, WaveformStyle::ThreeBand).unwrap();
        assert_eq!(detail.frame_count(), 3000);
        assert!(WaveformPreview::from_anlz_style(&sections, WaveformStyle::Rgb).is_none());
        assert_eq!(
            WaveformPreview::from_anlz_sections(&sections, WaveformStyle::Blue)
                .unwrap()
                .style,
            WaveformStyle::ThreeBand,
            "falls back to what exists"
        );
        assert_eq!(
            WaveformStyle::Rgb.fallback_order(),
            [
                WaveformStyle::Rgb,
                WaveformStyle::ThreeBand,
                WaveformStyle::Blue
            ]
        );
    }

    const NO_BAR: WaveformBar = WaveformBar {
        reach: 0.0,
        color: (0, 0, 0),
    };

    fn bar(level: u8, color: (u8, u8, u8)) -> WaveformBar {
        WaveformBar {
            reach: f32::from(level) / 127.0,
            color,
        }
    }

    #[test]
    fn blue_waveforms_shade_from_blue_to_cream_as_they_whiten() {
        let detail = WaveformDetail {
            style: WaveformStyle::Blue,
            data: vec![0b111_10101, 0b000_00011],
        };
        assert_eq!(
            detail.bars(0..1),
            [
                WaveformBar {
                    reach: 21.0 / 31.0,
                    color: WAVE_ALL
                },
                NO_BAR,
                NO_BAR
            ]
        );
        assert_eq!(detail.bars(1..2)[0].color, WAVE_LOW);
        let preview = WaveformPreview::blue(vec![20, 5, 31, 4]);
        assert_eq!(
            preview.bars(0..1)[0],
            WaveformBar {
                reach: 20.0 / 31.0,
                color: (175, 192, 218)
            }
        );
        assert_eq!(
            preview.bars(0..2)[0].reach,
            1.0,
            "the taller column wins a shared point"
        );
    }

    #[test]
    fn rgb_detail_reads_channels_in_order() {
        // rrrg ggbb bhhh hh00: red 7, green 2, blue 0, height 20.
        let bits: u16 = (7 << 13) | (2 << 10) | (20 << 2);
        let detail = WaveformDetail {
            style: WaveformStyle::Rgb,
            data: bits.to_be_bytes().to_vec(),
        };
        assert_eq!(
            detail.bars(0..1),
            [
                WaveformBar {
                    reach: 20.0 / 31.0,
                    color: (255, 73, 0)
                },
                NO_BAR,
                NO_BAR
            ]
        );
    }

    /// Pearson correlation of two series.
    fn correlation(a: &[f64], b: &[f64]) -> f64 {
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        let (ma, mb) = (mean(a), mean(b));
        let cov: f64 = a.iter().zip(b).map(|(x, y)| (x - ma) * (y - mb)).sum();
        let spread = |v: &[f64], m: f64| v.iter().map(|x| (x - m).powi(2)).sum::<f64>().sqrt();
        cov / (spread(a, ma) * spread(b, mb))
    }

    #[test]
    fn rgb_detail_colors_follow_the_rgb_preview() {
        // Each sample track's own PWV4 and PWV5. Averaged over each preview segment,
        // the detail's green must track the preview's green more closely than its
        // blue does, and the same for blue. The two tags scale their channels
        // differently, so only how they move together is compared.
        for track in ["1", "2"] {
            let dir = format!(
                "{}/../../resources/beat_link_trigger/sampleTracks/{track}/",
                env!("CARGO_MANIFEST_DIR")
            );
            let read =
                |name: &str| std::fs::read(format!("{dir}{name}")).expect("sample track waveform");
            let preview = WaveformPreview {
                style: WaveformStyle::Rgb,
                data: read("preview-color.data"),
            };
            let detail = WaveformDetail {
                style: WaveformStyle::Rgb,
                data: read("detail-color.data"),
            };
            let (segments, frames) = (preview.segment_count(), detail.frame_count());
            let [mut pg, mut pb, mut dg, mut db] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
            for s in 0..segments {
                let column = preview.bars(s..s + 1)[0];
                if column.reach == 0.0 {
                    continue;
                }
                let (mut sum_g, mut sum_b, mut weight) = (0.0, 0.0, 0.0);
                for f in s * frames / segments..(s + 1) * frames / segments {
                    let WaveformBar {
                        reach,
                        color: (_, g, b),
                    } = detail.bars(f..f + 1)[0];
                    let h = f64::from(reach);
                    (sum_g, sum_b, weight) = (
                        sum_g + f64::from(g) * h,
                        sum_b + f64::from(b) * h,
                        weight + h,
                    );
                }
                if weight > 0.0 {
                    let (_, g, b) = column.color;
                    pg.push(f64::from(g));
                    pb.push(f64::from(b));
                    dg.push(sum_g / weight);
                    db.push(sum_b / weight);
                }
            }
            assert!(
                correlation(&pg, &dg) > correlation(&pg, &db),
                "track {track}: detail green follows preview green"
            );
            assert!(
                correlation(&pb, &db) > correlation(&pb, &dg),
                "track {track}: detail blue follows preview blue"
            );
        }
    }

    #[test]
    fn rgb_preview_is_one_vivid_bar_as_tall_as_its_first_byte() {
        let preview = WaveformPreview {
            style: WaveformStyle::Rgb,
            data: vec![100, 0, 0, 40, 20, 10, 0, 0, 0, 0, 0, 0],
        };
        assert_eq!(
            preview.bars(0..1),
            [bar(100, (255, 128, 64)), NO_BAR, NO_BAR]
        );
        assert_eq!(preview.bars(1..2), [NO_BAR; 3], "silence draws nothing");
        assert_eq!(preview.bars(2..3), [NO_BAR; 3], "past the end");
    }

    #[test]
    fn three_band_columns_are_colored_by_the_bands_that_reach_each_point() {
        // Levels are stored low, mid, high.
        let preview = WaveformPreview {
            style: WaveformStyle::ThreeBand,
            data: vec![127, 64, 32, 10, 100, 0, 0, 20, 60, 50, 50, 0],
        };
        assert_eq!(
            preview.bars(0..1),
            [bar(127, WAVE_LOW), bar(64, WAVE_LOW_MID), bar(32, WAVE_ALL)]
        );
        assert_eq!(
            preview.bars(1..2),
            [bar(100, WAVE_MID), bar(10, WAVE_LOW_MID), NO_BAR]
        );
        assert_eq!(
            preview.bars(2..3),
            [bar(60, WAVE_HIGH), bar(20, WAVE_MID_HIGH), NO_BAR]
        );
        assert_eq!(
            preview.bars(3..4),
            [bar(50, WAVE_LOW_MID), NO_BAR, NO_BAR],
            "bands that reach equally share a bar"
        );
        assert_eq!(
            preview.bars(0..2),
            [
                bar(127, WAVE_LOW),
                bar(100, WAVE_LOW_MID),
                bar(32, WAVE_ALL)
            ],
            "each band's loudest"
        );
    }

    #[test]
    fn zoomed_in_three_band_detail_ramps_except_at_sharp_attacks() {
        let detail = WaveformDetail {
            style: WaveformStyle::ThreeBand,
            data: vec![40, 0, 0, 50, 0, 0, 0, 0, 0, 90, 0, 0, 10, 0, 0, 40, 0, 0],
        };
        assert_eq!(
            detail.bars_at(0.5),
            [
                WaveformBar {
                    reach: 45.0 / 127.0,
                    color: WAVE_LOW
                },
                NO_BAR,
                NO_BAR
            ]
        );
        assert_eq!(
            detail.bars_at(2.5),
            [NO_BAR; 3],
            "a kick does not grow out of silence early"
        );
        assert_eq!(
            detail.bars_at(4.5),
            [bar(10, WAVE_LOW), NO_BAR, NO_BAR],
            "nor out of a quiet frame"
        );
        assert_eq!(
            detail.bars_at(5.5),
            [bar(40, WAVE_LOW), NO_BAR, NO_BAR],
            "the last frame has nothing to ramp to"
        );
        assert_eq!(detail.bars_at(-1.0), [NO_BAR; 3]);
    }

    #[test]
    fn truncated_pcob_entry_is_skipped_not_a_panic() {
        // One PCPT entry cut off between its type byte and its loop time.
        for entry_len in 0x24..0x28 {
            let mut body = vec![0u8; 12];
            body[7] = 1;
            let mut entry = vec![0u8; entry_len];
            entry[..4].copy_from_slice(b"PCPT");
            body.extend(entry);
            assert!(CueList::from_anlz_pcob(&body).entries.is_empty());
            let sections = AnlzSection::parse_file(&anlz_writer::file(&[anlz_writer::section(
                "PCOB", 24, &body,
            )]));
            assert_eq!(
                CueList::from_anlz_sections(&sections),
                Some(CueList::default())
            );
        }
    }

    #[test]
    fn pwav_tag_too_short_for_its_length_field_is_ignored() {
        for len in 0..4 {
            let sections = AnlzSection::parse_file(&anlz_writer::file(&[anlz_writer::section(
                "PWAV",
                20,
                &vec![0u8; len],
            )]));
            assert_eq!(sections.len(), 1);
            assert!(WaveformPreview::from_anlz_style(&sections, WaveformStyle::Blue).is_none());
        }
    }

    #[test]
    fn extended_cue_positions_round_to_the_nearest_half_frame() {
        let entry = |cue_flag: u8, ms: u32, end: u32| {
            let mut e = vec![0u8; 0x38];
            e[..4].copy_from_slice(&0x38u32.to_le_bytes());
            e[6] = cue_flag;
            e[12..16].copy_from_slice(&ms.to_le_bytes());
            e[16..20].copy_from_slice(&end.to_le_bytes());
            e
        };
        let bytes = [entry(1, 1006, 0), entry(2, 2000, 2006)].concat();
        let m = Message::new(
            1,
            kind::CUE_LIST_EXT,
            vec![
                Field::number(0x2b04),
                Field::number(0),
                Field::number(bytes.len() as u32),
                Field::Binary(bytes),
                Field::number(2),
            ],
        );
        let list = CueList::from_nxs2_message(&m);
        // 1006 ms is 150.9 half-frames: Java rounds to 151, truncating gave 150 (1000 ms).
        assert_eq!(list.entries[0].cue_position, 151);
        assert_eq!(list.entries[0].cue_time, 1006);
        assert!(list.entries[1].is_loop);
        assert_eq!(list.entries[1].loop_position, 301);
    }

    #[test]
    fn fourcc_encoding() {
        assert_eq!(fourcc_protocol_number("PSSI"), u32::from_le_bytes(*b"PSSI"));
        assert_eq!(
            fourcc_protocol_number("EXT"),
            u32::from_le_bytes([b'E', b'X', b'T', 0])
        );
    }

    #[test]
    fn song_structure_unmasked() {
        let mut body = Vec::new();
        body.extend_from_slice(&24u32.to_be_bytes());
        body.extend_from_slice(&2u16.to_be_bytes());
        let mut rest = vec![0u8; 14];
        rest[0..2].copy_from_slice(&1u16.to_be_bytes()); // high mood
        rest[8..10].copy_from_slice(&65u16.to_be_bytes());
        for (i, (beat, kind)) in [(1u16, 1u16), (33, 2)].iter().enumerate() {
            let mut e = [0u8; 24];
            e[0..2].copy_from_slice(&((i + 1) as u16).to_be_bytes());
            e[2..4].copy_from_slice(&beat.to_be_bytes());
            e[4..6].copy_from_slice(&kind.to_be_bytes());
            e[7] = 1;
            rest.extend_from_slice(&e);
        }
        body.extend(rest);
        let s = SongStructure::from_pssi(&body).unwrap();
        assert_eq!(s.mood, TrackMood::High);
        assert_eq!(s.phrases.len(), 2);
        assert_eq!(s.phrase_label(&s.phrases[0]), "Intro 1");
        assert_eq!(s.phrase_at_beat(40).unwrap().0, 1);
        assert!(s.phrase_at_beat(65).is_none());
    }
}
