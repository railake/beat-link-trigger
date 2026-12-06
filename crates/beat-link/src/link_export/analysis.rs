//! A track's analysis, read from rekordbox's ANLZ files and shaped the way a
//! database server sends it: beat grids, waveforms, cue lists, raw tags and
//! artwork. Also builds the [`TrackData`] BLT itself shows for tracks players
//! load from us.

use super::catalog::{CatalogCue, CatalogTrack, TrackIds};
use crate::data::{
    rekordbox_color, AnlzSection, BeatGrid, ColorItem, CueList, DataReference, SearchableItem,
    SongStructure, TrackMetadata, WaveformDetail, WaveformPreview, WaveformStyle,
};
use crate::metadata_finder::TrackData;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The ANLZ files rekordbox keeps for a track.
#[derive(Debug, Clone, Default)]
pub struct Analysis {
    pub dat: Vec<AnlzSection>,
    pub ext: Vec<AnlzSection>,
    pub two_ex: Vec<AnlzSection>,
}

/// The `.DAT` path with another extension (`EXT`, `2EX`).
fn sibling(dat: &Path, extension: &str) -> PathBuf {
    dat.with_extension(extension)
}

fn read_sections(path: &Path) -> Vec<AnlzSection> {
    fs::read(path)
        .map(|b| AnlzSection::parse_file(&b))
        .unwrap_or_default()
}

impl Analysis {
    /// Read a track's `.DAT` and the `.EXT` and `.2EX` beside it (each optional).
    pub fn load(dat: &Path) -> Analysis {
        Analysis {
            dat: read_sections(dat),
            ext: read_sections(&sibling(dat, "EXT")),
            two_ex: read_sections(&sibling(dat, "2EX")),
        }
    }

    fn file(&self, extension: &[u8; 3]) -> Option<&[AnlzSection]> {
        match extension.to_ascii_uppercase().as_slice() {
            b"DAT" => Some(&self.dat),
            b"EXT" => Some(&self.ext),
            b"2EX" => Some(&self.two_ex),
            _ => None,
        }
    }

    /// A tag as `[padded length LE][fourcc][len_header BE][len_tag BE][header and body]`,
    /// zero-padded to four bytes, for the ANLZ tag request.
    pub fn tag_blob(&self, fourcc: &[u8; 4], extension: &[u8; 3]) -> Option<Vec<u8>> {
        let fourcc = std::str::from_utf8(fourcc).ok()?;
        let section = AnlzSection::find(self.file(extension)?, fourcc)?;
        let len_tag = 12 + section.body.len();
        let padded = len_tag.div_ceil(4) * 4;
        let mut out = Vec::with_capacity(4 + padded);
        out.extend_from_slice(&(padded as u32).to_le_bytes());
        out.extend_from_slice(section.fourcc.as_bytes());
        out.extend_from_slice(&section.len_header.to_be_bytes());
        out.extend_from_slice(&(len_tag as u32).to_be_bytes());
        out.extend_from_slice(&section.body);
        out.resize(4 + padded, 0);
        Some(out)
    }

    /// The bytes after a tag's own header.
    fn payload<'a>(sections: &'a [AnlzSection], fourcc: &str) -> Option<&'a [u8]> {
        let s = AnlzSection::find(sections, fourcc)?;
        s.body.get((s.len_header as usize).saturating_sub(12)..)
    }

    /// The beat grid as the database server sends it (little-endian, 16 bytes a beat).
    pub fn beat_grid_blob(&self) -> Option<Vec<u8>> {
        let beats = Self::payload(&self.dat, "PQTZ")?;
        let count = (beats.len() / 8) as u32;
        let mut out = Vec::with_capacity(20 + count as usize * 16);
        out.extend_from_slice(&[0x00, 0x00, 0x08, 0x00]);
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&(count * 16).to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        for beat in beats.chunks_exact(8) {
            out.push(beat[1]);
            out.push(0);
            out.extend_from_slice(&[beat[3], beat[2]]);
            out.extend_from_slice(&[beat[7], beat[6], beat[5], beat[4]]);
            out.extend_from_slice(&[0xff; 8]);
        }
        Some(out)
    }

    /// The monochrome overview: each PWAV column as two bytes (height, whiteness),
    /// then the tiny PWV2 preview, then a fixed tail.
    pub fn preview_blob(&self) -> Option<Vec<u8>> {
        const PWAV_FLOOR: u8 = 1;
        const PWV2_FLOOR: u8 = 1;
        const PWV2_MAX: u8 = 15;
        let pwav = Self::payload(&self.dat, "PWAV")?;
        let pwv2 = Self::payload(&self.dat, "PWV2").unwrap_or(&[]);
        let mut out = Vec::with_capacity(pwav.len() * 2 + pwv2.len() + 4);
        for &b in pwav {
            let b = (b & 0xe0) | (b & 0x1f).max(PWAV_FLOOR);
            out.push(b & 0x1f);
            out.push(b >> 5);
        }
        out.extend(pwv2.iter().map(|b| (b & 0x1f).clamp(PWV2_FLOOR, PWV2_MAX)));
        out.extend_from_slice(&[0x9e, 0xeb, 0x78, 0x10]);
        Some(out)
    }

    /// The monochrome scrolling waveform (PWV3) with its header.
    pub fn detail_blob(&self) -> Option<Vec<u8>> {
        let pwv3 = AnlzSection::find(&self.ext, "PWV3")?.waveform_entries()?;
        let count = pwv3.len() as u32;
        let mut out = Vec::with_capacity(20 + pwv3.len());
        for word in [count, 1, count, 150, 1] {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out.extend_from_slice(&pwv3);
        Some(out)
    }

    /// The VBR seek table (`4502`): 400 little-endian words and a trailing
    /// sample count, taken from the DAT `PVBR` payload (big-endian on disk).
    /// A compact four-byte section only carries the sample count.
    pub fn vbr_blob(&self) -> Option<Vec<u8>> {
        const VBR_LEN: usize = 1604;
        let section = AnlzSection::find(&self.dat, "PVBR")?;
        if section.len_header != 16 {
            return None;
        }
        let payload = Self::payload(&self.dat, "PVBR")?;
        let offset = match payload.len() {
            VBR_LEN => 0,
            4 => VBR_LEN - 4,
            _ => return None,
        };
        let mut reply = vec![0u8; VBR_LEN];
        for (output, recorded) in reply[offset..]
            .chunks_exact_mut(4)
            .zip(payload.chunks_exact(4))
        {
            output.copy_from_slice(recorded);
            output.reverse();
        }
        Some(reply)
    }
}

/// rekordbox's default hot cue colour codes for slots A–H (repeated for I–P).
const HOT_CUE_DEFAULTS: [u8; 8] = [43, 8, 23, 60, 19, 38, 1, 32];
/// The colour code an uncoloured hot loop is shown in.
const HOT_LOOP_DEFAULT: u8 = 36;

fn cue_entry(cue: &CatalogCue, previous: Option<u16>, next: Option<u16>) -> Vec<u8> {
    let comment: Vec<u8> = if cue.comment.is_empty() {
        Vec::new()
    } else {
        cue.comment
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    };
    let len = 0x4a + comment.len() + 8 + 0x2a;
    let mut e = vec![0u8; len];
    let is_loop = cue.end_ms.is_some_and(|end| end > cue.start_ms);
    e[0..4].copy_from_slice(&(len as u32).to_le_bytes());
    e[4] = cue.hot_cue;
    e[6] = if is_loop { 2 } else { 1 };
    e[10..12].copy_from_slice(&1000u16.to_le_bytes());
    e[12..16].copy_from_slice(&cue.start_ms.to_le_bytes());
    let out = if is_loop {
        cue.end_ms.unwrap_or(u32::MAX)
    } else {
        u32::MAX
    };
    e[16..20].copy_from_slice(&out.to_le_bytes());
    e[0x20..0x22].copy_from_slice(&previous.unwrap_or(0xffff).to_le_bytes());
    e[0x22..0x24].copy_from_slice(&next.unwrap_or(0xffff).to_le_bytes());
    e[0x34] = 0x56;
    e[0x48..0x4a].copy_from_slice(&(comment.len() as u16).to_le_bytes());
    let mut at = 0x4a;
    e[at..at + comment.len()].copy_from_slice(&comment);
    at += comment.len();
    e[at..at + 4].copy_from_slice(&[0x2c, 0, 0, 0]);
    at += 4;
    if cue.hot_cue != 0 {
        let code = match cue.color {
            0 if is_loop => HOT_LOOP_DEFAULT,
            0 => HOT_CUE_DEFAULTS[usize::from((cue.hot_cue - 1) % 8)],
            c => c,
        };
        let (r, g, b) = rekordbox_color(code).unwrap_or((0, 0, 0));
        e[at..at + 4].copy_from_slice(&[cue.color, r, g, b]);
    }
    e
}

/// A track's cues as an extended cue list: hot cues by slot, then memory
/// cues in order (each linked to its neighbours). Returns the blob and count.
pub fn extended_cues_blob(cues: &[CatalogCue]) -> (Vec<u8>, u32) {
    let mut hot: Vec<&CatalogCue> = cues
        .iter()
        .filter(|c| (1..=16).contains(&c.hot_cue))
        .collect();
    hot.sort_by_key(|c| c.hot_cue);
    let mut memory: Vec<&CatalogCue> = cues.iter().filter(|c| c.hot_cue == 0).collect();
    memory.sort_by_key(|c| c.start_ms);
    let mut out = Vec::new();
    for cue in &hot {
        out.extend(cue_entry(cue, None, None));
    }
    let last = memory.len().saturating_sub(1);
    for (i, cue) in memory.iter().enumerate() {
        let previous = i.checked_sub(1).map(|p| p as u16);
        let next = (i < last).then(|| (i + 1) as u16);
        out.extend(cue_entry(cue, previous, next));
    }
    (out, (hot.len() + memory.len()) as u32)
}

/// Which artwork file a request wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtworkSize {
    /// 80×80 (`_s`).
    Small,
    /// 240×240 (`_m`).
    Medium,
}

/// A track's artwork: the sized variant rekordbox made, else the original.
pub fn artwork(original: &Path, size: ArtworkSize) -> Option<Vec<u8>> {
    let stem = original.file_stem()?.to_string_lossy();
    let extension = original
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_else(|| "jpg".into());
    let suffixes: &[&str] = match size {
        ArtworkSize::Medium => &["_m", "_s"],
        ArtworkSize::Small => &["_s", "_m"],
    };
    suffixes
        .iter()
        .map(|suffix| original.with_file_name(format!("{stem}{suffix}.{extension}")))
        .chain(std::iter::once(original.to_path_buf()))
        .find_map(|path| fs::read(path).ok().filter(|b| !b.is_empty()))
}

/// What BLT shows about one of our tracks, built from the catalog and the
/// analysis files rather than asked of a database server.
pub fn track_data(
    track: &CatalogTrack,
    ids: TrackIds,
    analysis: &Analysis,
    reference: DataReference,
    preferred: WaveformStyle,
) -> TrackData {
    let item = |id: u32, label: &str| {
        (!label.is_empty()).then(|| SearchableItem {
            id,
            label: label.to_owned(),
        })
    };
    let all: Vec<AnlzSection> = analysis
        .ext
        .iter()
        .chain(&analysis.two_ex)
        .chain(&analysis.dat)
        .cloned()
        .collect();
    let cue_list = CueList::from_anlz_sections(&analysis.ext)
        .or_else(|| CueList::from_anlz_sections(&analysis.dat));
    let metadata = TrackMetadata {
        title: track.title.clone(),
        artist: item(ids.artist, &track.artist),
        original_artist: item(0, &track.original_artist),
        remixer: item(0, &track.remixer),
        album: item(ids.album, &track.album),
        label: item(ids.label, &track.label),
        genre: item(ids.genre, &track.genre),
        key: item(ids.key, &track.key),
        color: Some(ColorItem {
            id: track.color,
            label: String::new(),
        }),
        comment: track.comment.clone(),
        date_added: track.date_added.clone(),
        duration: track.duration_s,
        tempo: track.bpm_x100,
        rating: track.rating,
        year: track.year,
        bit_rate: track.bitrate,
        artwork_id: if track.artwork.is_some() { track.id } else { 0 },
        cue_list: cue_list.clone(),
    };
    let preview = WaveformPreview::from_anlz_sections(&all, preferred);
    let detail = WaveformDetail::from_anlz_sections(&all, preferred);
    let others = |taken: Option<WaveformStyle>| {
        WaveformStyle::ALL
            .into_iter()
            .filter(move |s| Some(*s) != taken)
    };
    let alternate_previews = others(preview.as_ref().map(|p| p.style))
        .filter_map(|s| WaveformPreview::from_anlz_style(&all, s))
        .collect();
    let alternate_details = others(detail.as_ref().map(|d| d.style))
        .filter_map(|s| WaveformDetail::from_anlz_style(&all, s))
        .collect();
    let mut data = TrackData {
        reference: Some(reference),
        metadata: Some(metadata),
        beat_grid: AnlzSection::find(&analysis.dat, "PQTZ")
            .and_then(|s| BeatGrid::from_anlz(&s.body))
            .map(Arc::new),
        cue_list,
        preview,
        detail,
        alternate_previews,
        alternate_details,
        color_detail: AnlzSection::find(&analysis.ext, "PWV5")
            .and_then(AnlzSection::waveform_entries),
        song_structure: AnlzSection::find(&analysis.ext, "PSSI")
            .and_then(|s| SongStructure::from_pssi(&s.body)),
        artwork: track
            .artwork
            .as_deref()
            .and_then(|p| artwork(p, ArtworkSize::Medium)),
        signature: None,
    };
    data.signature = data.compute_signature();
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(fourcc: &str, len_header: u32, body: Vec<u8>) -> AnlzSection {
        AnlzSection {
            fourcc: fourcc.into(),
            len_header,
            body,
        }
    }

    #[test]
    fn vbr_blob_byte_swaps_pvbr_words() {
        let mut body = vec![0, 0, 0, 0]; // PVBR header after common 12
        body.extend_from_slice(&0x1122_3344u32.to_be_bytes());
        body.extend(std::iter::repeat_n(0u8, 1596));
        body.extend_from_slice(&0x0102_0304u32.to_be_bytes());
        let analysis = Analysis {
            dat: vec![section("PVBR", 16, body)],
            ..Analysis::default()
        };
        let blob = analysis.vbr_blob().unwrap();
        assert_eq!(blob.len(), 1604);
        assert_eq!(&blob[0..4], &0x1122_3344u32.to_le_bytes());
        assert_eq!(&blob[1600..1604], &0x0102_0304u32.to_le_bytes());
    }

    #[test]
    fn beat_grid_is_reencoded_little_endian() {
        // PQTZ: 12 header bytes after the common header, then (beat, tempo, time).
        let mut body = vec![0, 0, 0, 0, 0, 0x08, 0, 0, 0, 0, 0, 2];
        body.extend_from_slice(&[0, 1, 0x32, 0x00, 0, 0, 0x01, 0xf4]);
        body.extend_from_slice(&[0, 2, 0x32, 0x00, 0, 0, 0x03, 0xe8]);
        let analysis = Analysis {
            dat: vec![section("PQTZ", 24, body)],
            ..Analysis::default()
        };
        let blob = analysis.beat_grid_blob().unwrap();
        assert_eq!(blob.len(), 20 + 32);
        assert_eq!(&blob[4..8], &2u32.to_le_bytes());
        assert_eq!(&blob[20..28], &[1, 0, 0x00, 0x32, 0xf4, 0x01, 0, 0]);
        assert_eq!(&blob[36..40], &[2, 0, 0x00, 0x32]);
    }

    #[test]
    fn tag_blob_frames_and_pads_the_section() {
        let analysis = Analysis {
            ext: vec![section("PSSI", 32, vec![1, 2, 3, 4, 5])],
            ..Analysis::default()
        };
        let blob = analysis.tag_blob(b"PSSI", b"EXT").unwrap();
        assert_eq!(&blob[0..4], &20u32.to_le_bytes());
        assert_eq!(&blob[4..8], b"PSSI");
        assert_eq!(&blob[8..12], &32u32.to_be_bytes());
        assert_eq!(&blob[12..16], &17u32.to_be_bytes());
        assert_eq!(blob.len(), 24);
        assert!(analysis.tag_blob(b"PSSI", b"DAT").is_none());
    }

    #[test]
    fn preview_splits_columns_and_appends_the_tail() {
        let body = vec![0, 0, 0, 2, 0, 0, 0, 0, 0xe5, 0x00];
        let analysis = Analysis {
            dat: vec![section("PWAV", 20, body)],
            ..Analysis::default()
        };
        assert_eq!(
            analysis.preview_blob().unwrap(),
            vec![5, 7, 1, 0, 0x9e, 0xeb, 0x78, 0x10]
        );
    }

    #[test]
    fn cue_list_puts_hot_cues_first_and_links_memory_cues() {
        let cues = vec![
            CatalogCue {
                hot_cue: 0,
                start_ms: 5000,
                ..CatalogCue::default()
            },
            CatalogCue {
                hot_cue: 2,
                start_ms: 1000,
                end_ms: Some(3000),
                ..CatalogCue::default()
            },
            CatalogCue {
                hot_cue: 0,
                start_ms: 2000,
                comment: "Drop".into(),
                ..CatalogCue::default()
            },
        ];
        let (blob, count) = extended_cues_blob(&cues);
        assert_eq!(count, 3);
        let first = u32::from_le_bytes(blob[0..4].try_into().unwrap()) as usize;
        assert_eq!(blob[4], 2);
        assert_eq!(blob[6], 2, "a loop");
        assert_eq!(&blob[16..20], &3000u32.to_le_bytes());
        let second = &blob[first..];
        assert_eq!(
            &second[12..16],
            &2000u32.to_le_bytes(),
            "memory cues in time order"
        );
        assert_eq!(&second[0x20..0x24], &[0xff, 0xff, 1, 0]);
        assert_eq!(u16::from_le_bytes([second[0x48], second[0x49]]), 10);
    }
}
