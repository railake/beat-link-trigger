//! Finding a collection track on exported media. Exported tracks keep their title
//! and artist but get new ids, so a player's track list (title and artist for each
//! id) is indexed by title, and ambiguous or doubtful matches are settled by
//! comparing track lengths.

use beat_link::data::TrackMetadata;
use beat_link::menu_loader::MediaTrack;
use std::collections::HashMap;

/// How close (in seconds) an exported track's length must be to count as the same.
pub const LENGTH_TOLERANCE: u32 = 2;

/// Fold text for matching: lowercase, trimmed, with runs of whitespace collapsed.
pub fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The result of looking for a track in an index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// One track with the same title and artist.
    Exact(u32),
    /// Tracks with the same title that need their lengths compared: several with
    /// the same artist, or ones whose artist could not be confirmed.
    Candidates(Vec<u32>),
    Missing,
}

/// The tracks on one media, indexed by title.
#[derive(Debug, Clone, Default)]
pub struct MediaIndex {
    tracks: Vec<MediaTrack>,
    by_title: HashMap<String, Vec<usize>>,
}

impl MediaIndex {
    pub fn new(tracks: Vec<MediaTrack>) -> MediaIndex {
        let mut by_title: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, t) in tracks.iter().enumerate() {
            by_title.entry(normalize(&t.title)).or_default().push(i);
        }
        MediaIndex { tracks, by_title }
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// Look for a track by title and artist.
    pub fn find(&self, title: &str, artist: &str) -> Found {
        let Some(same_title) = self.by_title.get(&normalize(title)) else {
            return Found::Missing;
        };
        let artist = normalize(artist);
        let same_artist: Vec<u32> = same_title
            .iter()
            .map(|&i| &self.tracks[i])
            .filter(|t| normalize(&t.label2) == artist)
            .map(|t| t.rekordbox_id)
            .collect();
        match same_artist.len() {
            1 => Found::Exact(same_artist[0]),
            0 => Found::Candidates(
                same_title
                    .iter()
                    .map(|&i| self.tracks[i].rekordbox_id)
                    .collect(),
            ),
            _ => Found::Candidates(same_artist),
        }
    }
}

/// Choose among candidates described by their metadata: the one whose length is
/// closest to `length` (within [`LENGTH_TOLERANCE`]), preferring a matching artist.
/// With no length to compare, a lone candidate with the right artist is accepted.
pub fn choose(candidates: &[(u32, TrackMetadata)], artist: &str, length: u32) -> Option<u32> {
    let artist = normalize(artist);
    let artist_ok = |md: &TrackMetadata| normalize(md.artist_label()) == artist;
    if length == 0 {
        let matching: Vec<u32> = candidates
            .iter()
            .filter(|(_, md)| artist_ok(md))
            .map(|(id, _)| *id)
            .collect();
        return (matching.len() == 1).then(|| matching[0]);
    }
    candidates
        .iter()
        .filter(|(_, md)| md.duration.abs_diff(length) <= LENGTH_TOLERANCE)
        .min_by_key(|(_, md)| (!artist_ok(md), md.duration.abs_diff(length)))
        .map(|(id, _)| *id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use beat_link::data::SearchableItem;

    fn media(id: u32, title: &str, artist: &str) -> MediaTrack {
        MediaTrack {
            rekordbox_id: id,
            title: title.into(),
            label2: artist.into(),
            sort_value: 0,
            item_type: 0x0704,
        }
    }

    fn metadata(artist: &str, duration: u32) -> TrackMetadata {
        TrackMetadata {
            artist: Some(SearchableItem {
                id: 1,
                label: artist.into(),
            }),
            duration,
            ..Default::default()
        }
    }

    #[test]
    fn finds_by_title_and_artist_ignoring_case_and_spacing() {
        let index = MediaIndex::new(vec![
            media(1, "Raptor (Original Mix)", "ISOxo & Knock2"),
            media(2, "Intro", "Someone"),
            media(3, "Intro", "Someone Else"),
            media(4, "Twice", "Same"),
            media(5, "Twice", "Same"),
        ]);
        assert_eq!(index.len(), 5);
        assert_eq!(
            index.find("raptor  (original mix) ", "isoxo & knock2"),
            Found::Exact(1)
        );
        assert_eq!(index.find("Intro", "Someone Else"), Found::Exact(3));
        assert_eq!(index.find("Intro", "Nobody"), Found::Candidates(vec![2, 3]));
        assert_eq!(index.find("Twice", "Same"), Found::Candidates(vec![4, 5]));
        assert_eq!(index.find("Absent", "Same"), Found::Missing);
    }

    #[test]
    fn chooses_by_length_then_artist() {
        let candidates = vec![(4, metadata("Same", 300)), (5, metadata("Same", 421))];
        assert_eq!(choose(&candidates, "Same", 420), Some(5));
        assert_eq!(choose(&candidates, "Same", 360), None);
        let candidates = vec![(2, metadata("Someone", 200)), (3, metadata("Nobody", 201))];
        assert_eq!(choose(&candidates, "Nobody", 200), Some(3));
        assert_eq!(choose(&candidates, "Nobody", 0), Some(3));
        assert_eq!(choose(&candidates, "Stranger", 0), None);
    }
}
