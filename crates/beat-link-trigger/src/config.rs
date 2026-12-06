//! The saved configuration: triggers, global expressions, and application settings.
//! Saved as JSON (`.bltj`); the original EDN `.blt` files can be imported with
//! [`crate::legacy`].

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The file extension for trigger files written by this version.
pub const TRIGGER_FILE_EXTENSION: &str = "bltj";

/// Which player(s) a trigger watches. Serialized as the original numbers:
/// -1 is Any Player, 0 is the Master Player, otherwise a player number; -2 (new
/// in this version) is Each Player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "i8", into = "i8")]
pub enum PlayerChoice {
    /// The one player that best matches (enabled and playing), as in the original.
    Any,
    /// Every player separately: each can activate the trigger on its own.
    Each,
    Master,
    Player(u8),
}

impl From<i8> for PlayerChoice {
    fn from(n: i8) -> Self {
        match n {
            -2 => PlayerChoice::Each,
            n if n < 0 => PlayerChoice::Any,
            0 => PlayerChoice::Master,
            n => PlayerChoice::Player(n as u8),
        }
    }
}

impl From<PlayerChoice> for i8 {
    fn from(p: PlayerChoice) -> i8 {
        match p {
            PlayerChoice::Any => -1,
            PlayerChoice::Each => -2,
            PlayerChoice::Master => 0,
            PlayerChoice::Player(n) => n as i8,
        }
    }
}

impl std::fmt::Display for PlayerChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlayerChoice::Any => write!(f, "Any Player"),
            PlayerChoice::Each => write!(f, "Each Player"),
            PlayerChoice::Master => write!(f, "Master Player"),
            PlayerChoice::Player(n) => write!(f, "Player {n}"),
        }
    }
}

impl PlayerChoice {
    /// The choices offered in the Watch menu.
    pub fn choices() -> Vec<PlayerChoice> {
        let mut v = vec![PlayerChoice::Any, PlayerChoice::Each, PlayerChoice::Master];
        v.extend((1..=6).map(PlayerChoice::Player));
        v
    }
}

/// What a trigger sends when it activates and deactivates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum MessageKind {
    #[default]
    Note,
    #[serde(rename = "CC")]
    Cc,
    Clock,
    Link,
    Custom,
}

impl MessageKind {
    pub const ALL: [MessageKind; 5] = [
        MessageKind::Note,
        MessageKind::Cc,
        MessageKind::Clock,
        MessageKind::Link,
        MessageKind::Custom,
    ];
    pub fn label(self) -> &'static str {
        match self {
            MessageKind::Note => "Note",
            MessageKind::Cc => "CC",
            MessageKind::Clock => "Clock",
            MessageKind::Link => "Link",
            MessageKind::Custom => "Custom",
        }
    }
    pub fn from_label(s: &str) -> Option<Self> {
        MessageKind::ALL.iter().copied().find(|m| m.label() == s)
    }
}

/// When a trigger is enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum EnabledMode {
    #[default]
    Never,
    #[serde(rename = "On-Air")]
    OnAir,
    Custom,
    Always,
}

impl EnabledMode {
    pub const ALL: [EnabledMode; 4] = [
        EnabledMode::Never,
        EnabledMode::OnAir,
        EnabledMode::Custom,
        EnabledMode::Always,
    ];
    pub fn label(self) -> &'static str {
        match self {
            EnabledMode::Never => "Never",
            EnabledMode::OnAir => "On-Air",
            EnabledMode::Custom => "Custom",
            EnabledMode::Always => "Always",
        }
    }
    pub fn from_label(s: &str) -> Option<Self> {
        EnabledMode::ALL.iter().copied().find(|m| m.label() == s)
    }
}

/// Whether a clock trigger sends Start or Continue when activating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ClockStart {
    #[default]
    Start,
    Continue,
}

fn default_note() -> u8 {
    127
}
fn default_channel() -> u8 {
    1
}
fn yes() -> bool {
    true
}
fn new_uuid() -> String {
    // A random-enough identifier without pulling in a UUID crate.
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut h = RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    let a = h.finish();
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(a);
    format!("{:016x}{:016x}", a, h2.finish())
}

/// One row in the Triggers window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct TriggerConfig {
    #[serde(default = "new_uuid")]
    pub uuid: String,
    #[serde(default)]
    pub comment: String,
    #[serde(default = "default_players")]
    pub players: PlayerChoice,
    /// The MIDI output name (None if no output chosen).
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub message: MessageKind,
    #[serde(default = "default_note")]
    pub note: u8,
    #[serde(default = "default_channel")]
    pub channel: u8,
    #[serde(default)]
    pub enabled: EnabledMode,
    /// Clock: send Start/Continue when activated.
    #[serde(default = "yes")]
    pub send: bool,
    #[serde(default)]
    pub start: ClockStart,
    /// Clock: send Stop when deactivated.
    #[serde(default = "yes")]
    pub stop: bool,
    /// Link: align bars, not just beats.
    #[serde(default = "yes")]
    pub bar: bool,
    /// Link: start and stop the Link transport.
    #[serde(default)]
    pub start_stop: bool,
    /// Rhai expressions by kind (see [`crate::expressions::TRIGGER_EXPRESSIONS`]).
    #[serde(default)]
    pub expressions: BTreeMap<String, String>,
    /// Clojure expressions imported from a Java-era file, kept for reference.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub legacy_expressions: BTreeMap<String, String>,
    /// What the trigger responds to (see [`crate::rules`]).
    #[serde(default)]
    pub event: crate::rules::TriggerEvent,
    /// What must be true for the trigger to fire, besides being switched on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<crate::rules::Condition>,
    /// What the trigger does. Classic triggers keep these in `message` and the
    /// fields after it until [`crate::rules::normalize`] moves them here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<crate::rules::Action>,
}

fn default_players() -> PlayerChoice {
    PlayerChoice::Any
}

impl Default for TriggerConfig {
    fn default() -> Self {
        TriggerConfig {
            uuid: new_uuid(),
            comment: String::new(),
            players: PlayerChoice::Any,
            output: None,
            message: MessageKind::Note,
            note: 127,
            channel: 1,
            enabled: EnabledMode::Never,
            send: true,
            start: ClockStart::Start,
            stop: true,
            bar: true,
            start_stop: false,
            expressions: BTreeMap::new(),
            legacy_expressions: BTreeMap::new(),
            event: crate::rules::TriggerEvent::Playing,
            conditions: Vec::new(),
            actions: Vec::new(),
        }
    }
}

impl TriggerConfig {
    /// Give the trigger a fresh identity (after duplication).
    pub fn with_new_uuid(mut self) -> Self {
        self.uuid = new_uuid();
        self
    }
    pub fn expression(&self, kind: &str) -> &str {
        self.expressions.get(kind).map(String::as_str).unwrap_or("")
    }
}

/// Carabiner (Ableton Link bridge) synchronization modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SyncMode {
    #[default]
    Off,
    /// Link tempo is controlled by triggers set to send Link messages ("Triggers").
    Manual,
    /// Link follows the Pro DJ Link tempo master.
    Passive,
    /// Bidirectional: the Virtual CDJ can become tempo master, following Link.
    Full,
}

impl SyncMode {
    pub const ALL: [SyncMode; 4] = [
        SyncMode::Off,
        SyncMode::Manual,
        SyncMode::Passive,
        SyncMode::Full,
    ];
    pub fn label(self) -> &'static str {
        match self {
            SyncMode::Off => "Off",
            SyncMode::Manual => "Triggers",
            SyncMode::Passive => "Passive",
            SyncMode::Full => "Full",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct CarabinerConfig {
    pub host: String,
    pub port: u16,
    pub latency_ms: i64,
    pub sync_mode: SyncMode,
    pub bars: bool,
}

impl Default for CarabinerConfig {
    fn default() -> Self {
        CarabinerConfig {
            host: "127.0.0.1".into(),
            port: 17000,
            latency_ms: 1,
            sync_mode: SyncMode::Off,
            bars: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct OverlayConfig {
    pub enabled: bool,
    pub port: u16,
    /// A custom template; the built-in one is used when absent.
    pub template: Option<PathBuf>,
    /// Folder of extra static files served under `/public/`.
    pub public_folder: Option<PathBuf>,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        OverlayConfig {
            enabled: false,
            port: 17081,
            template: None,
            public_folder: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct PlaylistConfig {
    pub enabled: bool,
    pub file: Option<PathBuf>,
    /// Seconds a track must be on the air before it is written.
    pub min_play_seconds: u64,
    /// Only record tracks played by the tempo master.
    pub master_only: bool,
    /// Append to an existing file instead of replacing it.
    pub append: bool,
}

impl Default for PlaylistConfig {
    fn default() -> Self {
        PlaylistConfig {
            enabled: false,
            file: None,
            min_play_seconds: 10,
            master_only: false,
            append: false,
        }
    }
}

/// Which player's screen the CDJ Screens window copies for a deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum DisplayStyle {
    /// The CDJ-2000NXS2's 800×480 screen.
    Nxs2,
    /// The CDJ-3000's (and 3000X's) 1280×720 screen.
    #[default]
    Cdj3000,
}

impl DisplayStyle {
    /// Every layout we can draw, in the order the menus list them.
    pub const ALL: [DisplayStyle; 2] = [DisplayStyle::Nxs2, DisplayStyle::Cdj3000];

    /// The model name shown in menus and on the housing.
    pub fn label(self) -> &'static str {
        match self {
            DisplayStyle::Nxs2 => "CDJ-2000NXS2",
            DisplayStyle::Cdj3000 => "CDJ-3000",
        }
    }

    /// The layout a connected player would show: a CDJ-3000's for 3000s and
    /// virtual decks, a CDJ-2000NXS2's for everything else.
    pub fn for_player(name: &str, is_virtual: bool) -> Self {
        if is_virtual || name.contains("3000") {
            DisplayStyle::Cdj3000
        } else {
            DisplayStyle::Nxs2
        }
    }
}

/// Light or dark interface. The GUI follows the system setting unless one is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }

    fn is_system(&self) -> bool {
        *self == Appearance::System
    }
}

/// The whole saved configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct Settings {
    /// The version of the program that wrote the file.
    pub beat_link_trigger_version: String,
    pub triggers: Vec<TriggerConfig>,
    /// Global expressions by kind (see [`crate::expressions::GLOBAL_EXPRESSIONS`]).
    pub expressions: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub legacy_expressions: BTreeMap<String, String>,
    /// The name the virtual CDJ announces.
    pub device_name: String,
    pub carabiner: CarabinerConfig,
    pub overlay: OverlayConfig,
    pub playlist: PlaylistConfig,
    /// Set recording (audio plus a Markdown tracklist).
    pub recorder: crate::recorder::RecorderConfig,
    /// Show files to open at startup.
    pub shows: Vec<PathBuf>,
    /// Metadata archives to attach to Opus Quad USB slots (1-3) at startup.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata_archives: BTreeMap<u8, PathBuf>,
    /// Named "My Settings" presets that can be sent to players.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub player_presets: BTreeMap<String, beat_link::player_settings::PlayerSettings>,
    /// The WAVEFORM COLOR chosen for a player number, where it differs from what
    /// the model suggests (players don't report the setting).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub waveform_styles: BTreeMap<u8, beat_link::data::WaveformStyle>,
    /// The screen layout chosen for a player number, where it differs from what
    /// its model suggests (so a 3000 can be drawn as an NXS2, and vice versa).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub display_styles: BTreeMap<u8, DisplayStyle>,
    /// Light or dark GUI; by default, whatever the system uses.
    #[serde(skip_serializing_if = "Appearance::is_system")]
    pub appearance: Appearance,
    /// DVS / Performance mode: this computer plays the audio so needle search works.
    #[cfg(feature = "dvs")]
    #[serde(default, skip_serializing_if = "crate::dvs::DvsConfig::is_default")]
    pub dvs: crate::dvs::DvsConfig,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            beat_link_trigger_version: crate::VERSION.into(),
            // None: a new user starts on the Triggers page's recipes.
            triggers: Vec::new(),
            expressions: BTreeMap::new(),
            legacy_expressions: BTreeMap::new(),
            device_name: "BeatLinkTrigger".into(),
            carabiner: CarabinerConfig::default(),
            overlay: OverlayConfig::default(),
            playlist: PlaylistConfig::default(),
            recorder: crate::recorder::RecorderConfig::default(),
            shows: Vec::new(),
            metadata_archives: BTreeMap::new(),
            player_presets: BTreeMap::new(),
            waveform_styles: BTreeMap::new(),
            display_styles: BTreeMap::new(),
            appearance: Appearance::System,
            #[cfg(feature = "dvs")]
            dvs: crate::dvs::DvsConfig::default(),
        }
    }
}

impl Settings {
    /// Read settings from a file; `.blt` files from the Java version are imported.
    pub fn load(path: &Path) -> io::Result<Settings> {
        if path.extension().map(|e| e == "blt").unwrap_or(false) {
            return crate::legacy::import_blt(path);
        }
        let text = fs::read_to_string(path)?;
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Write settings to a file, atomically.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut copy = self.clone();
        copy.beat_link_trigger_version = crate::VERSION.into();
        let text = serde_json::to_string_pretty(&copy).map_err(io::Error::other)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_atomically(path, text.as_bytes())
    }

    pub fn global_expression(&self, kind: &str) -> &str {
        self.expressions.get(kind).map(String::as_str).unwrap_or("")
    }
}

/// Write `contents` to a temporary file next to `path`, flush it to disk, then
/// rename it over `path`: after a crash or power loss the file holds either the old
/// contents or the new ones, never a truncated or empty file.
pub fn write_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(contents)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// Where the application keeps its preferences and logs.
pub fn app_dirs() -> Option<directories::ProjectDirs> {
    directories::ProjectDirs::from("org", "Deep Symmetry", "Beat Link Trigger")
}

/// The default preferences file (the equivalent of the Java preferences node).
pub fn default_preferences_path() -> PathBuf {
    app_dirs()
        .map(|d| d.config_dir().join("preferences.bltj"))
        .unwrap_or_else(|| PathBuf::from("beat-link-trigger-preferences.bltj"))
}

/// Environment variable that supplies the Device Library Plus database key, taking
/// precedence over the stored one.
pub const DATABASE_KEY_ENV: &str = "BLT_DATABASE_KEY";

/// Where the Device Library Plus database key is stored. It is kept out of the
/// settings file so that it is not shared along with trigger configurations.
pub fn database_key_path() -> PathBuf {
    default_preferences_path().with_file_name("device-library-plus.key")
}

/// The Device Library Plus database key from the environment or the key file, if any.
pub fn load_database_key() -> Option<String> {
    read_key(DATABASE_KEY_ENV, &database_key_path())
}

/// Store (or with `None`, forget) the Device Library Plus database key.
pub fn store_database_key(key: Option<&str>) -> io::Result<()> {
    write_key(&database_key_path(), key)
}

/// A key from an environment variable, or failing that from a key file.
pub fn read_key(env: &str, path: &std::path::Path) -> Option<String> {
    std::env::var(env)
        .ok()
        .or_else(|| fs::read_to_string(path).ok())
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
}

/// Write a key file readable only by the current user (on Unix), or with `None`,
/// remove it.
pub fn write_key(path: &std::path::Path, key: Option<&str>) -> io::Result<()> {
    match key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(key) => {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            use std::io::Write;
            options.open(path)?.write_all(key.as_bytes())
        }
        None => match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_follows_the_system_unless_chosen() {
        let settings = Settings::default();
        assert_eq!(settings.appearance, Appearance::System);
        // Left out of the file until something else is chosen.
        assert!(!serde_json::to_string(&settings)
            .unwrap()
            .contains("appearance"));
        let light = Settings {
            appearance: Appearance::Light,
            ..Settings::default()
        };
        let text = serde_json::to_string(&light).unwrap();
        assert!(text.contains(r#""appearance":"light""#));
        assert_eq!(
            serde_json::from_str::<Settings>(&text).unwrap().appearance,
            Appearance::Light
        );
    }

    #[test]
    fn round_trip_json() {
        let mut s = Settings::default();
        s.triggers.push(TriggerConfig::default());
        s.triggers[0].players = PlayerChoice::Player(3);
        s.triggers[0].message = MessageKind::Cc;
        s.triggers[0].enabled = EnabledMode::OnAir;
        s.triggers[0]
            .expressions
            .insert("activation".into(), "log_info(\"hi\")".into());
        let text = serde_json::to_string(&s).unwrap();
        assert!(text.contains("\"players\":3"));
        assert!(text.contains("\"message\":\"CC\""));
        assert!(text.contains("\"enabled\":\"On-Air\""));
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn tolerant_of_missing_fields() {
        let s: Settings = serde_json::from_str(r#"{"triggers":[{"comment":"x"}]}"#).unwrap();
        assert_eq!(s.triggers[0].note, 127);
        assert_eq!(s.triggers[0].players, PlayerChoice::Any);
        assert_eq!(s.carabiner.port, 17000);
        assert!(s.player_presets.is_empty());
        assert!(s.waveform_styles.is_empty());
        assert!(s.display_styles.is_empty());
    }

    #[test]
    fn ignores_the_old_real_player_number_option() {
        // Files saved before BLT always acted as a player have this option; it is ignored.
        let s: Settings =
            serde_json::from_str(r#"{"send-status":false,"device-name":"Booth"}"#).unwrap();
        assert_eq!(s.device_name, "Booth");
        assert!(!serde_json::to_string(&s).unwrap().contains("send-status"));
    }

    #[test]
    fn waveform_styles_round_trip_and_are_omitted_when_empty() {
        use beat_link::data::WaveformStyle;
        let mut s = Settings::default();
        assert!(!serde_json::to_string(&s)
            .unwrap()
            .contains("waveform-styles"));
        s.waveform_styles.insert(2, WaveformStyle::Rgb);
        s.waveform_styles.insert(3, WaveformStyle::ThreeBand);
        let text = serde_json::to_string(&s).unwrap();
        assert!(
            text.contains("\"waveform-styles\":{\"2\":\"Rgb\",\"3\":\"ThreeBand\"}"),
            "{text}"
        );
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn display_styles_round_trip_and_are_omitted_when_empty() {
        let mut s = Settings::default();
        assert!(!serde_json::to_string(&s)
            .unwrap()
            .contains("display-styles"));
        s.display_styles.insert(1, DisplayStyle::Cdj3000);
        s.display_styles.insert(4, DisplayStyle::Nxs2);
        let text = serde_json::to_string(&s).unwrap();
        assert!(
            text.contains("\"display-styles\":{\"1\":\"Cdj3000\",\"4\":\"Nxs2\"}"),
            "{text}"
        );
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn display_style_follows_the_player_model() {
        assert_eq!(
            DisplayStyle::for_player("CDJ-3000", false),
            DisplayStyle::Cdj3000
        );
        assert_eq!(
            DisplayStyle::for_player("CDJ-3000X", false),
            DisplayStyle::Cdj3000
        );
        assert_eq!(
            DisplayStyle::for_player("CDJ-2000NXS2", false),
            DisplayStyle::Nxs2
        );
        assert_eq!(
            DisplayStyle::for_player("Simulated CDJ", true),
            DisplayStyle::Cdj3000
        );
    }

    #[test]
    fn player_presets_round_trip_and_are_omitted_when_empty() {
        let mut s = Settings::default();
        assert!(!serde_json::to_string(&s)
            .unwrap()
            .contains("player-presets"));
        let mut booth = beat_link::player_settings::PlayerSettings::default();
        assert!(booth.set("jog-mode", "CDJ"));
        s.player_presets.insert("Booth".into(), booth);
        let text = serde_json::to_string(&s).unwrap();
        assert!(text.contains("\"player-presets\""));
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back, s);
    }
}
