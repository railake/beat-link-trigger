//! The tracklist kept alongside a set recording, written as Markdown.
//!
//! A deck's track joins the tracklist once it has been heard for long enough
//! ([`Tracklist::new`]'s `min_play_seconds`), so tracks that were only cued in the
//! headphones are left out. Its timestamp is the moment it first became audible,
//! measured on the recording's own clock, so the times line up with the audio file.
//! "Audible" means playing, and also on the air once anything has reported a channel
//! on the air (a DJM mixer, an all-in-one, or BLT's own on-air integrations such as
//! the Xone:96 one). Without that, players never report being on the air, so playing
//! is enough. Pausing and resuming the same loaded track keeps one entry.

use beat_link::packets::{TrackSourceSlot, TrackType};
use chrono::{DateTime, Local};
use std::collections::HashMap;
use std::fmt::Write as _;

/// Identifies a loaded track, to tell when a deck loads a different one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrackKey {
    pub source_player: u8,
    pub source_slot: TrackSourceSlot,
    pub track_type: TrackType,
    pub rekordbox_id: u32,
}

/// What is known about a track, for the tracklist.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub label: String,
    pub genre: String,
    /// The musical key, as rekordbox labels it (for example "8A" or "Am").
    pub key: String,
    /// The track's own tempo, in beats per minute.
    pub bpm: Option<f64>,
}

/// A snapshot of one deck, taken from a status packet.
#[derive(Debug, Clone, PartialEq)]
pub struct DeckObservation {
    pub player: u8,
    /// The player's model, for example "CDJ-3000X".
    pub deck_name: String,
    /// The loaded track, if any.
    pub track: Option<TrackKey>,
    pub playing: bool,
    /// Whether the player reports its mixer channel on the air.
    pub on_air: bool,
    /// The track's metadata, once it has been found.
    pub info: Option<TrackInfo>,
    /// Where the track was loaded from, for example "Player 2 USB (CDJ-3000X)".
    pub source: Option<String>,
}

/// A track that made it into the tracklist.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub player: u8,
    pub deck_name: String,
    pub key: TrackKey,
    pub info: Option<TrackInfo>,
    pub source: Option<String>,
    /// Seconds into the recording when the track first became audible.
    pub start: f64,
    /// The time of day it first became audible.
    pub clock: DateTime<Local>,
}

impl Entry {
    /// The title, or a description of the track when its metadata never arrived.
    pub fn title(&self) -> String {
        match &self.info {
            Some(info) if !info.title.is_empty() => info.title.clone(),
            _ => match self.key.track_type {
                TrackType::Rekordbox => {
                    format!("Unknown track (rekordbox id {})", self.key.rekordbox_id)
                }
                TrackType::CdDigitalAudio => format!("CD track {}", self.key.rekordbox_id),
                _ => "Unknown track".to_string(),
            },
        }
    }

    pub fn artist(&self) -> &str {
        self.info.as_ref().map(|i| i.artist.as_str()).unwrap_or("")
    }

    /// How the deck is labelled in the tracklist, for example "2 (CDJ-3000X)".
    pub fn deck(&self) -> String {
        if self.deck_name.is_empty() {
            self.player.to_string()
        } else {
            format!("{} ({})", self.player, self.deck_name)
        }
    }

    pub fn source_label(&self) -> &str {
        self.source.as_deref().unwrap_or("Unknown source")
    }
}

/// The current load on a deck.
#[derive(Debug, Default)]
struct DeckSession {
    track: Option<TrackKey>,
    /// When the track first became audible: (seconds into the recording, time of day).
    first_heard: Option<(f64, DateTime<Local>)>,
    /// When the current stretch of audibility began.
    audible_since: Option<f64>,
    /// Audible seconds before the current stretch.
    heard: f64,
    /// Index of the entry, once the track has been heard for long enough.
    entry: Option<usize>,
}

impl DeckSession {
    fn heard_at(&self, at: f64) -> f64 {
        self.heard
            + self
                .audible_since
                .map_or(0.0, |since| (at - since).max(0.0))
    }
}

/// Builds the tracklist from deck observations.
#[derive(Debug)]
pub struct Tracklist {
    min_play_seconds: f64,
    /// Whether to require on-air channels once on-air information shows up.
    use_on_air: bool,
    /// Whether any player has reported being on the air.
    on_air_seen: bool,
    entries: Vec<Entry>,
    decks: HashMap<u8, DeckSession>,
}

impl Tracklist {
    pub fn new(min_play_seconds: f64, use_on_air: bool) -> Tracklist {
        Tracklist {
            min_play_seconds: min_play_seconds.max(0.0),
            use_on_air,
            on_air_seen: false,
            entries: Vec::new(),
            decks: HashMap::new(),
        }
    }

    /// Whether on-air information is being used to decide what the audience hears.
    pub fn using_on_air(&self) -> bool {
        self.use_on_air && self.on_air_seen
    }

    /// Take in a deck's state at `at` seconds into the recording. Returns true when
    /// the tracklist changed (a track joined it, or an entry's details arrived).
    pub fn update(&mut self, at: f64, clock: DateTime<Local>, obs: &DeckObservation) -> bool {
        self.on_air_seen |= obs.on_air;
        let audible = obs.playing && (obs.on_air || !self.using_on_air());
        let deck = self.decks.entry(obs.player).or_default();
        if deck.track != obs.track {
            *deck = DeckSession {
                track: obs.track.clone(),
                ..Default::default()
            };
        }
        if obs.track.is_none() {
            return false;
        }
        match (audible, deck.audible_since) {
            (true, None) => {
                deck.audible_since = Some(at);
                deck.first_heard.get_or_insert((at, clock));
            }
            (false, Some(since)) => {
                deck.heard += (at - since).max(0.0);
                deck.audible_since = None;
            }
            _ => {}
        }
        let mut changed = false;
        if deck.entry.is_none() && deck.heard_at(at) >= self.min_play_seconds {
            if let (Some((start, clock)), Some(key)) = (deck.first_heard, deck.track.clone()) {
                deck.entry = Some(self.entries.len());
                self.entries.push(Entry {
                    player: obs.player,
                    deck_name: obs.deck_name.clone(),
                    key,
                    info: None,
                    source: None,
                    start,
                    clock,
                });
                changed = true;
            }
        }
        if let Some(entry) = deck.entry.and_then(|i| self.entries.get_mut(i)) {
            if obs.info.is_some() && entry.info != obs.info {
                entry.info = obs.info.clone();
                changed = true;
            }
            if obs.source.is_some() && entry.source != obs.source {
                entry.source = obs.source.clone();
                changed = true;
            }
        }
        changed
    }

    /// A player left the network: whatever it had loaded is finished.
    pub fn deck_lost(&mut self, player: u8) {
        self.decks.remove(&player);
    }

    /// The tracks played so far, in the order they were first heard.
    pub fn entries(&self) -> Vec<Entry> {
        let mut entries = self.entries.clone();
        entries.sort_by(|a, b| a.start.total_cmp(&b.start));
        entries
    }
}

/// Facts about the recording for the top of the tracklist file.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingSummary {
    pub title: String,
    pub started: DateTime<Local>,
    /// The audio file names (more than one when a WAV or AIFF reached its size limit).
    pub audio_files: Vec<String>,
    /// For example "WAV, 48 kHz, 24-bit, stereo".
    pub format: String,
    /// For example "DJM-A9, channels 1-2".
    pub input: String,
    /// The recording's length, once it has finished.
    pub length: Option<f64>,
    /// Problems worth recording with the set, such as dropouts.
    pub notes: Vec<String>,
}

/// Format seconds as H:MM:SS.
pub fn format_timestamp(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    format!(
        "{}:{:02}:{:02}",
        total / 3600,
        (total / 60) % 60,
        total % 60
    )
}

/// Format a tempo without needless decimals ("128", "127.5").
pub fn format_bpm(bpm: f64) -> String {
    let rounded = (bpm * 10.0).round() / 10.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0}")
    } else {
        format!("{rounded:.1}")
    }
}

/// Escape text for a Markdown table cell, so titles like "*NSYNC" or "A|B" show as written.
pub fn escape_cell(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '|' | '~' => {
                out.push('\\');
                out.push(c);
            }
            '\r' | '\n' | '\t' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Distinct sources in order of first use, with how many tracks each provided.
pub fn sources(entries: &[Entry]) -> Vec<(String, usize)> {
    let mut result: Vec<(String, usize)> = Vec::new();
    for e in entries {
        match result.iter_mut().find(|(s, _)| s == e.source_label()) {
            Some((_, n)) => *n += 1,
            None => result.push((e.source_label().to_string(), 1)),
        }
    }
    result
}

/// Render the tracklist file. A Source column is added when tracks came from more
/// than one player, USB or other media; otherwise the single source is named above
/// the table.
pub fn render_markdown(summary: &RecordingSummary, entries: &[Entry]) -> String {
    let mut md = String::new();
    let _ = writeln!(md, "# {}\n", escape_cell(&summary.title));
    let _ = writeln!(
        md,
        "- **Recorded:** {}",
        summary.started.format("%A %-d %B %Y, %H:%M:%S")
    );
    let files = summary
        .audio_files
        .iter()
        .map(|f| format!("`{f}`"))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(
        md,
        "- **Audio:** {}",
        if files.is_empty() {
            "none"
        } else {
            files.as_str()
        }
    );
    let _ = writeln!(md, "- **Format:** {}", summary.format);
    let _ = writeln!(md, "- **Input:** {}", escape_cell(&summary.input));
    match summary.length {
        Some(length) => {
            let _ = writeln!(md, "- **Length:** {}", format_timestamp(length));
        }
        None => {
            let _ = writeln!(md, "- **Length:** recording in progress");
        }
    }
    let _ = writeln!(md, "- **Tracks:** {}", entries.len());
    let sources = sources(entries);
    let multiple_sources = sources.len() > 1;
    if let [(only, _)] = sources.as_slice() {
        let _ = writeln!(md, "- **Source:** {}", escape_cell(only));
    }
    for note in &summary.notes {
        let _ = writeln!(md, "- **Note:** {}", escape_cell(note));
    }

    md.push_str("\n## Tracklist\n\n");
    if entries.is_empty() {
        md.push_str("No tracks yet.\n");
    } else {
        md.push_str("| # | Time | Clock | Artist | Title | BPM | Key | Deck |");
        md.push_str(if multiple_sources {
            " Source |\n"
        } else {
            "\n"
        });
        md.push_str("|--:|-----:|------:|--------|-------|----:|-----|------|");
        md.push_str(if multiple_sources {
            "--------|\n"
        } else {
            "\n"
        });
        for (i, e) in entries.iter().enumerate() {
            let info = e.info.as_ref();
            let bpm = info
                .and_then(|i| i.bpm)
                .filter(|b| *b > 0.0)
                .map(format_bpm)
                .unwrap_or_default();
            let key = info.map(|i| i.key.as_str()).unwrap_or("");
            let _ = write!(
                md,
                "| {} | {} | {} | {} | {} | {} | {} | {} |",
                i + 1,
                format_timestamp(e.start),
                e.clock.format("%H:%M:%S"),
                escape_cell(e.artist()),
                escape_cell(&e.title()),
                bpm,
                escape_cell(key),
                escape_cell(&e.deck()),
            );
            if multiple_sources {
                let _ = write!(md, " {} |", escape_cell(e.source_label()));
            }
            md.push('\n');
        }
    }

    if multiple_sources {
        md.push_str("\n## Sources\n\n");
        for (source, count) in &sources {
            let _ = writeln!(
                md,
                "- {}: {count} track{}",
                escape_cell(source),
                if *count == 1 { "" } else { "s" }
            );
        }
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn key(source_player: u8, id: u32) -> TrackKey {
        TrackKey {
            source_player,
            source_slot: TrackSourceSlot::UsbSlot,
            track_type: TrackType::Rekordbox,
            rekordbox_id: id,
        }
    }

    fn info(title: &str, artist: &str) -> TrackInfo {
        TrackInfo {
            title: title.into(),
            artist: artist.into(),
            key: "8A".into(),
            bpm: Some(128.0),
            ..Default::default()
        }
    }

    /// A deck with no mixer reporting on-air channels.
    fn obs(player: u8, track: Option<TrackKey>, playing: bool) -> DeckObservation {
        let source = track
            .as_ref()
            .map(|k| format!("Player {} USB", k.source_player));
        DeckObservation {
            player,
            deck_name: "CDJ-3000X".into(),
            track,
            playing,
            on_air: false,
            info: None,
            source,
        }
    }

    fn on_air(mut o: DeckObservation, on_air: bool) -> DeckObservation {
        o.on_air = on_air;
        o
    }

    fn clock() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 4, 21, 30, 0).unwrap()
    }

    #[test]
    fn cued_tracks_are_left_out_and_played_ones_keep_their_start_time() {
        let mut list = Tracklist::new(30.0, true);
        // Deck 2 plays a track from the start of the recording.
        assert!(!list.update(0.0, clock(), &obs(2, Some(key(2, 1)), true)));
        assert!(
            list.update(30.0, clock(), &obs(2, Some(key(2, 1)), true)),
            "confirmed after 30 s"
        );
        // Deck 3 previews a track for 10 s, then loads another one and plays it.
        list.update(40.0, clock(), &obs(3, Some(key(3, 7)), true));
        list.update(50.0, clock(), &obs(3, Some(key(3, 7)), false));
        list.update(55.0, clock(), &obs(3, Some(key(3, 8)), false));
        list.update(60.0, clock(), &obs(3, Some(key(3, 8)), true));
        assert!(!list.update(80.0, clock(), &obs(3, Some(key(3, 8)), true)));
        assert!(list.update(90.0, clock(), &obs(3, Some(key(3, 8)), true)));
        let entries = list.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!((entries[0].start, entries[0].key.rekordbox_id), (0.0, 1));
        assert_eq!((entries[1].start, entries[1].key.rekordbox_id), (60.0, 8));
    }

    #[test]
    fn with_a_mixer_only_time_on_the_air_counts() {
        let mut list = Tracklist::new(30.0, true);
        // Before anything reports on-air channels, playing is enough.
        list.update(0.0, clock(), &obs(1, Some(key(1, 1)), true));
        assert!(!list.using_on_air());
        // The mixer reports deck 1 on the air; deck 2 plays a track in the headphones.
        list.update(5.0, clock(), &on_air(obs(1, Some(key(1, 1)), true), true));
        assert!(list.using_on_air());
        list.update(10.0, clock(), &on_air(obs(2, Some(key(2, 2)), true), false));
        list.update(60.0, clock(), &on_air(obs(1, Some(key(1, 1)), true), true));
        list.update(60.0, clock(), &on_air(obs(2, Some(key(2, 2)), true), false));
        assert_eq!(
            list.entries().len(),
            1,
            "cued for 50 s but never on the air"
        );
        // The DJ brings deck 2 up.
        list.update(70.0, clock(), &on_air(obs(2, Some(key(2, 2)), true), true));
        list.update(100.0, clock(), &on_air(obs(2, Some(key(2, 2)), true), true));
        let entries = list.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[1].start, 70.0,
            "timestamped when it went on the air"
        );

        // With on-air checks turned off, cueing counts as playing.
        let mut list = Tracklist::new(30.0, false);
        list.update(0.0, clock(), &on_air(obs(1, Some(key(1, 1)), true), true));
        list.update(10.0, clock(), &on_air(obs(2, Some(key(2, 2)), true), false));
        list.update(40.0, clock(), &on_air(obs(1, Some(key(1, 1)), true), true));
        list.update(40.0, clock(), &on_air(obs(2, Some(key(2, 2)), true), false));
        assert_eq!(list.entries().len(), 2);
    }

    #[test]
    fn pauses_add_up_and_resuming_does_not_duplicate() {
        let mut list = Tracklist::new(30.0, true);
        list.update(10.0, clock(), &obs(1, Some(key(1, 5)), true));
        list.update(30.0, clock(), &obs(1, Some(key(1, 5)), false)); // heard 20 s
        list.update(100.0, clock(), &obs(1, Some(key(1, 5)), true));
        assert!(
            !list.update(105.0, clock(), &obs(1, Some(key(1, 5)), true)),
            "25 s so far"
        );
        assert!(
            list.update(110.0, clock(), &obs(1, Some(key(1, 5)), true)),
            "30 s heard"
        );
        list.update(200.0, clock(), &obs(1, Some(key(1, 5)), false));
        list.update(210.0, clock(), &obs(1, Some(key(1, 5)), true));
        let entries = list.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].start, 10.0,
            "timestamp is when it was first heard"
        );
    }

    #[test]
    fn metadata_arriving_later_updates_the_entry() {
        let mut list = Tracklist::new(0.0, true);
        assert!(list.update(5.0, clock(), &obs(2, Some(key(2, 9)), true)));
        assert_eq!(list.entries()[0].title(), "Unknown track (rekordbox id 9)");
        let mut with_info = obs(2, Some(key(2, 9)), true);
        with_info.info = Some(info("Concrete Angel", "Gareth Emery"));
        assert!(list.update(6.0, clock(), &with_info));
        assert!(
            !list.update(7.0, clock(), &with_info),
            "no change, no rewrite"
        );
        assert_eq!(list.entries()[0].title(), "Concrete Angel");
    }

    #[test]
    fn losing_a_deck_ends_its_track() {
        let mut list = Tracklist::new(30.0, true);
        list.update(0.0, clock(), &obs(4, Some(key(4, 3)), true));
        list.deck_lost(4);
        // The player comes back still playing the same track: a fresh start.
        list.update(20.0, clock(), &obs(4, Some(key(4, 3)), true));
        list.update(50.0, clock(), &obs(4, Some(key(4, 3)), true));
        assert_eq!(list.entries()[0].start, 20.0);
    }

    #[test]
    fn markdown_names_the_source_only_when_there_is_more_than_one() {
        let summary = RecordingSummary {
            title: "Set recording".into(),
            started: clock(),
            audio_files: vec!["2026-12-04 21-30 Set.wav".into()],
            format: "WAV, 48 kHz, 24-bit, stereo".into(),
            input: "DJM-A9, channels 1-2".into(),
            length: Some(3725.0),
            notes: vec![],
        };
        let mut list = Tracklist::new(0.0, true);
        let mut a = obs(2, Some(key(2, 1)), true);
        a.info = Some(info("One | Two", "*NSYNC"));
        list.update(0.0, clock(), &a);
        let one_source = render_markdown(&summary, &list.entries());
        assert!(
            one_source.contains("- **Source:** Player 2 USB\n"),
            "{one_source}"
        );
        assert!(
            one_source.contains(
                "| 1 | 0:00:00 | 21:30:00 | \\*NSYNC | One \\| Two | 128 | 8A | 2 (CDJ-3000X) |\n"
            ),
            "{one_source}"
        );
        assert!(one_source.contains("- **Length:** 1:02:05"));
        assert!(!one_source.contains("## Sources"));

        let mut b = obs(3, Some(key(3, 4)), true);
        b.info = Some(TrackInfo {
            bpm: Some(127.5),
            ..info("Second", "Someone")
        });
        list.update(65.0, clock(), &b);
        let two_sources = render_markdown(&summary, &list.entries());
        assert!(two_sources.contains("| Deck | Source |\n"), "{two_sources}");
        assert!(two_sources.contains("| 2 | 0:01:05 | 21:30:00 | Someone | Second | 127.5 | 8A | 3 (CDJ-3000X) | Player 3 USB |\n"), "{two_sources}");
        assert!(
            two_sources
                .contains("## Sources\n\n- Player 2 USB: 1 track\n- Player 3 USB: 1 track\n"),
            "{two_sources}"
        );
        assert!(!two_sources.contains("**Source:**"));
    }

    #[test]
    fn timestamps_and_tempos_are_formatted_for_people() {
        assert_eq!(format_timestamp(0.4), "0:00:00");
        assert_eq!(format_timestamp(59.9), "0:00:59");
        assert_eq!(format_timestamp(3600.0 * 7.0 + 61.0), "7:01:01");
        assert_eq!(format_bpm(128.0), "128");
        assert_eq!(format_bpm(127.96), "128");
        assert_eq!(format_bpm(174.25), "174.3");
        assert_eq!(escape_cell("a\nb_c"), "a b\\_c");
    }
}
