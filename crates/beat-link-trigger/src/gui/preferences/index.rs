//! What the Settings window holds: its panes, every setting on them (for the
//! search field), and the back and forward history between panes, as djay
//! Pro's preferences keep them (`DJPreferencesDestinations`,
//! `DJPreferencesNavigationHistory`).

use super::super::icons::Icon;
use super::super::theme::pal;
use eframe::egui::Color32;

/// A page of the Settings window, chosen from its sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pane {
    General,
    Network,
    Players,
    Link,
    Outputs,
    Recording,
}

impl Pane {
    /// Every pane, in sidebar order.
    pub const ALL: [Pane; 6] = [
        Pane::General,
        Pane::Network,
        Pane::Players,
        Pane::Link,
        Pane::Outputs,
        Pane::Recording,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Pane::General => "General",
            Pane::Network => "Pro DJ Link",
            Pane::Players => "Players",
            Pane::Link => "Ableton Link",
            Pane::Outputs => "Outputs",
            Pane::Recording => "Recording",
        }
    }

    /// The line under the pane's title.
    pub fn summary(self) -> &'static str {
        match self {
            Pane::General => "How Beat Link Trigger looks, and where it keeps your work.",
            Pane::Network => "How Beat Link Trigger joins the players' network and reads their media.",
            Pane::Players => "How the decks and the CDJ Screens window draw each player, and DVS / Performance mode.",
            Pane::Link => "Share tempo and beats with Ableton Live and other Link apps, through Carabiner.",
            Pane::Outputs => "Show what is playing in OBS, and keep a log of every track played.",
            Pane::Recording => "Where set recordings go, in what format, and how their tracklists are kept.",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Pane::General => Icon::Gear,
            Pane::Network => Icon::Network,
            Pane::Players => Icon::Player,
            Pane::Link => Icon::Link,
            Pane::Outputs => Icon::Overlay,
            Pane::Recording => Icon::Record,
        }
    }

    /// The color of the pane's icon tile, the same in both appearances.
    pub fn tint(self) -> Color32 {
        match self {
            Pane::General => pal::TILE_GRAY,
            Pane::Network => pal::TILE_BLUE,
            Pane::Players => pal::TILE_ORANGE,
            Pane::Link => pal::TILE_VIOLET,
            Pane::Outputs => pal::TILE_PINK,
            Pane::Recording => pal::TILE_RED,
        }
    }

    /// Whether the sidebar leaves a gap above this pane: the panes about this
    /// program and the players come first, then the ones about other software.
    pub fn starts_group(self) -> bool {
        self == Pane::Link
    }
}

/// One setting, as the search field finds it and the panes label it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    /// Unique among rows; picks the row to flash after a search.
    pub id: &'static str,
    pub pane: Pane,
    /// The group the row sits in on its pane, shown with search results.
    pub section: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    /// Other words someone might search for it by.
    pub keywords: &'static str,
}

const fn row(
    id: &'static str,
    pane: Pane,
    section: &'static str,
    label: &'static str,
    help: &'static str,
    keywords: &'static str,
) -> Row {
    Row {
        id,
        pane,
        section,
        label,
        help,
        keywords,
    }
}

pub const APPEARANCE: Row = row(
    "appearance",
    Pane::General,
    "Display",
    "Appearance",
    "Light, dark, or whatever the system uses.",
    "theme light dark mode system colors",
);
pub const CONFIG_FILE: Row = row(
    "config-file",
    Pane::General,
    "Configuration",
    "Working configuration",
    "Save Now writes triggers, shows and settings here; quitting saves the preferences.",
    "file save preferences bltj location finder",
);

pub const NETWORK_STATUS: Row = row(
    "network-status",
    Pane::Network,
    "Connection",
    "Pro DJ Link network",
    "",
    "online offline connect disconnect reconnect dj link prolink",
);
pub const DEVICE_NAME: Row = row(
    "device-name",
    Pane::Network,
    "Connection",
    "Device name",
    "What the players and mixer see this computer as. Changes take effect the next time you go online.",
    "name virtual cdj announce",
);
pub const DATABASE_KEY: Row = row(
    "database-key",
    Pane::Network,
    "Device Library Plus",
    "Database key",
    "With it, archives are read from their exportLibrary.db, and the Opus Quad is used without rekordbox lighting mode, from the next time you go online.",
    "sqlcipher exportlibrary opus quad archive library plus",
);
pub const OPEN_ARCHIVES: Row = row(
    "open-archives",
    Pane::Network,
    "Device Library Plus",
    "Opus Quad archives",
    "Attach a metadata archive to each USB slot.",
    "opus quad usb archive metadata xdj-az",
);

pub const WAVEFORM_COLOR: Row = row(
    "waveform-color",
    Pane::Players,
    "Decks",
    "Waveform color",
    "Players don't report their WAVEFORM COLOR setting. Auto reads it from the media a track came from, or else judges it from the model.",
    "waveform colour rgb blue 3-band three band style",
);
pub const DISPLAY_STYLE: Row = row(
    "display-style",
    Pane::Players,
    "Decks",
    "CDJ screen style",
    "Which player's display the CDJ Screens window copies for each deck. Auto follows the connected model; choose another to preview a CDJ-3000 or CDJ-2000NXS2 layout.",
    "cdj screen style layout nxs2 3000 display model",
);
pub const DVS_MODE: Row = row(
    "dvs-mode",
    Pane::Players,
    "DVS / Performance",
    "DVS / Performance mode",
    "This computer plays the audio so needle search works. Put a CDJ in LINK CONTROL (USB MIDI) and plug it in over USB (or through the DJM) to drive the playhead from its needle pad.",
    "dvs performance hid controller needle search scrub audio playback",
);
pub const DVS_HID: Row = row(
    "dvs-hid",
    Pane::Players,
    "DVS / Performance",
    "HID controllers",
    "Pioneer CDJs seen over USB while in controller mode.",
    "hid usb cdj needle pad controller pioneer alphatheta",
);
pub const CDJ_SCREENS: Row = row(
    "cdj-screens",
    Pane::Players,
    "Windows",
    "CDJ Screens",
    "Every player's screen, rebuilt from what it reports, with remote controls.",
    "cdj screens display window full screen",
);
pub const OPEN_REMOTE: Row = row(
    "open-remote",
    Pane::Players,
    "Windows",
    "Player Remote",
    "Load tracks and send My Settings presets to the players.",
    "remote presets my settings load",
);

pub const CARABINER_STATUS: Row = row(
    "carabiner-status",
    Pane::Link,
    "Carabiner",
    "Carabiner",
    "A small program that bridges to Ableton Link. Start it, then connect.",
    "ableton link connect bridge",
);
pub const CARABINER_HOST: Row = row(
    "carabiner-host",
    Pane::Link,
    "Carabiner",
    "Host",
    "The computer Carabiner runs on.",
    "address ip carabiner",
);
pub const CARABINER_PORT: Row = row(
    "carabiner-port",
    Pane::Link,
    "Carabiner",
    "Port",
    "Carabiner listens on 17000 unless told otherwise.",
    "carabiner tcp",
);
pub const LINK_LATENCY: Row = row(
    "link-latency",
    Pane::Link,
    "Timing",
    "Latency",
    "How late Link's audio is heard, to line the beats up.",
    "delay offset milliseconds ms",
);
pub const LINK_BARS: Row = row(
    "link-bars",
    Pane::Link,
    "Timing",
    "Align at bar level",
    "Line Link's bars up with the players' bars, not just their beats.",
    "bars beats phase downbeat",
);
pub const OPEN_LINK: Row = row(
    "open-link",
    Pane::Link,
    "Timing",
    "Sync mode and tempo master",
    "Choose how tempo flows between Link and the players.",
    "sync passive full triggers tempo master",
);

pub const OVERLAY_ENABLED: Row = row(
    "overlay-enabled",
    Pane::Outputs,
    "OBS overlay",
    "Overlay server",
    "A local web page showing what is playing, to add as a browser source in OBS.",
    "obs stream web server browser source http",
);
pub const OVERLAY_PORT: Row = row(
    "overlay-port",
    Pane::Outputs,
    "OBS overlay",
    "Port",
    "Where the overlay is served on this computer.",
    "overlay http address",
);
pub const OVERLAY_TEMPLATE: Row = row(
    "overlay-template",
    Pane::Outputs,
    "OBS overlay",
    "Template",
    "Leave empty for the built-in page.",
    "html custom overlay",
);
pub const OVERLAY_PUBLIC: Row = row(
    "overlay-public",
    Pane::Outputs,
    "OBS overlay",
    "Public folder",
    "Images and CSS served alongside the template.",
    "static files images css overlay",
);
pub const PLAYLIST_ENABLED: Row = row(
    "playlist-enabled",
    Pane::Outputs,
    "Playlist writer",
    "Write a playlist",
    "Keep a CSV log of the tracks played, for set lists and royalty reports.",
    "csv log royalty set list history",
);
pub const PLAYLIST_FILE: Row = row(
    "playlist-file",
    Pane::Outputs,
    "Playlist writer",
    "File",
    "The CSV file to write to.",
    "playlist csv path",
);
pub const PLAYLIST_MIN: Row = row(
    "playlist-min",
    Pane::Outputs,
    "Playlist writer",
    "Count a track after",
    "Seconds a track must play before it is written.",
    "minimum seconds play time",
);
pub const PLAYLIST_MASTER: Row = row(
    "playlist-master",
    Pane::Outputs,
    "Playlist writer",
    "Only the tempo master",
    "Ignore tracks playing on the other decks.",
    "master tempo deck",
);
pub const PLAYLIST_APPEND: Row = row(
    "playlist-append",
    Pane::Outputs,
    "Playlist writer",
    "Append to the existing file",
    "Otherwise the file is replaced when writing starts.",
    "append replace overwrite",
);

pub const REC_FOLDER: Row = row(
    "rec-folder",
    Pane::Recording,
    "Files",
    "Folder",
    "Where recordings go.",
    "recordings location music directory",
);
pub const REC_NAME: Row = row(
    "rec-name",
    Pane::Recording,
    "Files",
    "Name",
    "Added to the date and time to name each recording.",
    "file name prefix",
);
pub const REC_FORMAT: Row = row(
    "rec-format",
    Pane::Recording,
    "Files",
    "Format",
    "WAV, AIFF and FLAC are lossless; MP3 files are the smallest.",
    "wav aiff flac mp3 bit depth bitrate 16 24 kbit",
);
pub const REC_MIN_PLAY: Row = row(
    "rec-min-play",
    Pane::Recording,
    "Tracklist",
    "List a track after",
    "Seconds a track must be heard before it goes in the tracklist.",
    "tracklist minimum seconds",
);
pub const REC_ON_AIR: Row = row(
    "rec-on-air",
    Pane::Recording,
    "Tracklist",
    "Only count on-air time",
    "When a DJM mixer reports which channels are on the air, count only that time.",
    "on air djm mixer channel fader",
);
pub const OPEN_RECORDER: Row = row(
    "open-recorder",
    Pane::Recording,
    "Input",
    "Audio input and levels",
    "Choose the input and its channels, and check levels.",
    "audio input device channels sample rate meters monitor",
);

/// Every row, pane by pane, in the order the panes show them.
pub const ROWS: &[Row] = &[
    APPEARANCE,
    CONFIG_FILE,
    NETWORK_STATUS,
    DEVICE_NAME,
    DATABASE_KEY,
    OPEN_ARCHIVES,
    WAVEFORM_COLOR,
    DISPLAY_STYLE,
    DVS_MODE,
    DVS_HID,
    CDJ_SCREENS,
    OPEN_REMOTE,
    CARABINER_STATUS,
    CARABINER_HOST,
    CARABINER_PORT,
    LINK_LATENCY,
    LINK_BARS,
    OPEN_LINK,
    OVERLAY_ENABLED,
    OVERLAY_PORT,
    OVERLAY_TEMPLATE,
    OVERLAY_PUBLIC,
    PLAYLIST_ENABLED,
    PLAYLIST_FILE,
    PLAYLIST_MIN,
    PLAYLIST_MASTER,
    PLAYLIST_APPEND,
    OPEN_RECORDER,
    REC_FOLDER,
    REC_NAME,
    REC_FORMAT,
    REC_MIN_PLAY,
    REC_ON_AIR,
];

/// The rows matching every word of `query`, ignoring case, in [`ROWS`] order.
/// A query word matches the start of a word in a row's label, help, keywords,
/// section or pane title, so "carab" finds Carabiner but "port" does not find
/// "report". A query with no words matches nothing.
pub fn search(query: &str) -> Vec<&'static Row> {
    let wanted = words(query);
    if wanted.is_empty() {
        return Vec::new();
    }
    ROWS.iter()
        .filter(|row| {
            let have = words(
                &[
                    row.label,
                    row.help,
                    row.keywords,
                    row.section,
                    row.pane.title(),
                ]
                .join(" "),
            );
            wanted
                .iter()
                .all(|w| have.iter().any(|h| h.starts_with(w.as_str())))
        })
        .collect()
}

/// Lowercase words, split at anything but letters, digits and hyphens.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_alphanumeric() || c == '-'))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The panes visited before and after the one showing, for the window's back
/// and forward buttons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    current: Pane,
    back: Vec<Pane>,
    forward: Vec<Pane>,
}

/// How many panes back the history reaches.
const HISTORY_LIMIT: usize = 50;

impl History {
    pub fn new(pane: Pane) -> Self {
        History {
            current: pane,
            back: Vec::new(),
            forward: Vec::new(),
        }
    }

    pub fn current(&self) -> Pane {
        self.current
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// Show `pane`, remembering the one it replaces and forgetting the way
    /// forward. Returns false, changing nothing, when `pane` is showing already.
    pub fn go(&mut self, pane: Pane) -> bool {
        if pane == self.current {
            return false;
        }
        self.back.push(self.current);
        if self.back.len() > HISTORY_LIMIT {
            self.back.remove(0);
        }
        self.forward.clear();
        self.current = pane;
        true
    }

    /// Return to the previous pane, if there is one.
    pub fn go_back(&mut self) -> bool {
        match self.back.pop() {
            Some(pane) => {
                self.forward.push(self.current);
                self.current = pane;
                true
            }
            None => false,
        }
    }

    /// Undo [`History::go_back`], if nothing was visited since.
    pub fn go_forward(&mut self) -> bool {
        match self.forward.pop() {
            Some(pane) => {
                self.back.push(self.current);
                self.current = pane;
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn ids(rows: &[&Row]) -> Vec<&'static str> {
        rows.iter().map(|r| r.id).collect()
    }

    #[test]
    fn row_ids_are_unique_and_every_pane_has_rows() {
        let unique: HashSet<_> = ROWS.iter().map(|r| r.id).collect();
        assert_eq!(unique.len(), ROWS.len());
        for pane in Pane::ALL {
            assert!(ROWS.iter().any(|r| r.pane == pane), "{pane:?} has no rows");
        }
    }

    #[test]
    fn rows_are_listed_pane_by_pane_in_sidebar_order() {
        let order = |pane: Pane| {
            Pane::ALL
                .iter()
                .position(|p| *p == pane)
                .unwrap_or(usize::MAX)
        };
        assert!(ROWS
            .windows(2)
            .all(|w| order(w[0].pane) <= order(w[1].pane)));
    }

    #[test]
    fn empty_or_blank_queries_match_nothing() {
        assert!(search("").is_empty());
        assert!(search("   ").is_empty());
    }

    #[test]
    fn finds_a_row_by_label_ignoring_case() {
        assert_eq!(ids(&search("APPEARANCE")), ["appearance"]);
    }

    #[test]
    fn finds_a_row_by_keyword() {
        assert_eq!(ids(&search("sqlcipher")), ["database-key"]);
        assert_eq!(ids(&search("dark")), ["appearance"]);
    }

    #[test]
    fn every_word_must_match() {
        assert_eq!(ids(&search("port overlay")), ["overlay-port"]);
        assert!(search("port flac").is_empty());
    }

    #[test]
    fn a_pane_title_finds_its_rows_in_order() {
        let found = search("recording");
        assert!(found.len() >= 6);
        assert!(found.iter().all(|r| r.pane == Pane::Recording
            || r.label.to_lowercase().contains("record")
            || r.keywords.contains("record")
            || r.help.to_lowercase().contains("record")));
        assert_eq!(
            found.iter().filter(|r| r.pane == Pane::Recording).count(),
            ROWS.iter().filter(|r| r.pane == Pane::Recording).count()
        );
    }

    #[test]
    fn results_keep_the_panes_order() {
        let found = search("port");
        assert_eq!(ids(&found), ["carabiner-port", "overlay-port"]);
    }

    #[test]
    fn words_match_from_their_beginnings() {
        assert_eq!(ids(&search("carab host")), ["carabiner-host"]);
        assert_eq!(ids(&search("exportlibrary.db")), ["database-key"]);
        assert!(search("ort").is_empty());
    }

    #[test]
    fn unknown_words_match_nothing() {
        assert!(search("zzzz-not-a-setting").is_empty());
    }

    #[test]
    fn history_starts_with_nowhere_to_go() {
        let history = History::new(Pane::General);
        assert_eq!(history.current(), Pane::General);
        assert!(!history.can_go_back());
        assert!(!history.can_go_forward());
    }

    #[test]
    fn going_back_and_forward_retraces_the_panes() {
        let mut history = History::new(Pane::General);
        assert!(history.go(Pane::Link));
        assert!(history.go(Pane::Outputs));
        assert!(history.go_back());
        assert_eq!(history.current(), Pane::Link);
        assert!(history.go_back());
        assert_eq!(history.current(), Pane::General);
        assert!(!history.go_back());
        assert!(history.go_forward());
        assert!(history.go_forward());
        assert_eq!(history.current(), Pane::Outputs);
        assert!(!history.go_forward());
    }

    #[test]
    fn going_somewhere_new_forgets_the_way_forward() {
        let mut history = History::new(Pane::General);
        history.go(Pane::Link);
        history.go_back();
        assert!(history.can_go_forward());
        history.go(Pane::Recording);
        assert!(!history.can_go_forward());
        assert!(history.go_back());
        assert_eq!(history.current(), Pane::General);
    }

    #[test]
    fn going_to_the_pane_showing_changes_nothing() {
        let mut history = History::new(Pane::Players);
        assert!(!history.go(Pane::Players));
        assert!(!history.can_go_back());
    }

    #[test]
    fn history_is_bounded() {
        let mut history = History::new(Pane::General);
        for i in 0..(HISTORY_LIMIT * 3) {
            history.go(Pane::ALL[1 + i % (Pane::ALL.len() - 1)]);
            history.go(Pane::General);
        }
        let mut steps = 0;
        while history.go_back() {
            steps += 1;
        }
        assert_eq!(steps, HISTORY_LIMIT);
    }
}
