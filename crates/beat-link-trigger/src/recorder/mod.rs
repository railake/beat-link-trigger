//! Set recording: records the mix from an audio input (a mixer's USB audio, or an
//! interface fed from the booth or record output) to WAV, AIFF, FLAC or MP3, and
//! keeps a Markdown tracklist next to it. The tracklist gives each track's time in
//! the recording and the player and media (which player's USB or SD, an Opus Quad
//! USB, rekordbox...) it was loaded from; see [`tracklist`] for how tracks are
//! chosen.
//!
//! Audio capture and encoding need the `recording` feature (on by default). Without
//! it, [`Recorder::start`] explains that recording is not built in.

pub mod tracklist;

#[cfg(feature = "recording")]
mod capture;
#[cfg(feature = "recording")]
pub mod encode;
#[cfg(feature = "recording")]
mod session;
#[cfg(not(feature = "recording"))]
#[path = "unsupported.rs"]
mod session;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use session::{Monitor, Session};
use std::path::PathBuf;
use std::str::FromStr;
use tracklist::{DeckObservation, Entry};

/// The audio file formats recordings can be written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AudioFormat {
    #[default]
    Wav,
    Aiff,
    Flac,
    Mp3,
}

impl AudioFormat {
    pub const ALL: [AudioFormat; 4] = [
        AudioFormat::Wav,
        AudioFormat::Aiff,
        AudioFormat::Flac,
        AudioFormat::Mp3,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AudioFormat::Wav => "WAV",
            AudioFormat::Aiff => "AIFF",
            AudioFormat::Flac => "FLAC",
            AudioFormat::Mp3 => "MP3",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            AudioFormat::Wav => "wav",
            AudioFormat::Aiff => "aiff",
            AudioFormat::Flac => "flac",
            AudioFormat::Mp3 => "mp3",
        }
    }

    /// Whether the format keeps every bit (and so has a bit depth rather than a bitrate).
    pub fn is_lossless(self) -> bool {
        self != AudioFormat::Mp3
    }
}

impl FromStr for AudioFormat {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str()
        {
            "wav" | "wave" => Ok(AudioFormat::Wav),
            "aiff" | "aif" => Ok(AudioFormat::Aiff),
            "flac" => Ok(AudioFormat::Flac),
            "mp3" => Ok(AudioFormat::Mp3),
            other => Err(format!(
                "{other:?} is not a recording format (wav, aiff, flac or mp3)"
            )),
        }
    }
}

/// Recording settings, saved with the rest of the configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct RecorderConfig {
    /// Where recordings go; `Music/Beat Link Trigger Recordings` when not set.
    pub folder: Option<PathBuf>,
    /// Added to the date and time to name each recording.
    pub name: String,
    pub format: AudioFormat,
    /// Bits per sample for WAV, AIFF and FLAC: 16 or 24.
    pub bit_depth: u16,
    /// Constant bitrate for MP3, in kbit/s.
    pub mp3_bitrate: u32,
    /// The audio input's name; the system default input when not set.
    pub device: Option<String>,
    /// The first input channel to record, counting from 1.
    pub first_channel: u16,
    /// Record two channels (first_channel and the next) rather than one.
    pub stereo: bool,
    /// The sample rate; the input's own rate when not set.
    pub sample_rate: Option<u32>,
    /// Seconds a track must be heard before it goes in the tracklist.
    pub min_play_seconds: u64,
    /// When players report on-air channels (from a DJM mixer, say), only count time
    /// a track is on the air.
    pub on_air_only: bool,
}

impl Default for RecorderConfig {
    fn default() -> Self {
        RecorderConfig {
            folder: None,
            name: "Set".into(),
            format: AudioFormat::Wav,
            bit_depth: 24,
            mp3_bitrate: 320,
            device: None,
            first_channel: 1,
            stereo: true,
            sample_rate: None,
            min_play_seconds: 30,
            on_air_only: true,
        }
    }
}

impl RecorderConfig {
    pub fn channels(&self) -> u16 {
        if self.stereo {
            2
        } else {
            1
        }
    }

    /// The settings with any out-of-range values (from a hand-edited file) replaced.
    pub fn normalized(&self) -> RecorderConfig {
        let mut c = self.clone();
        if !matches!(c.bit_depth, 16 | 24) {
            c.bit_depth = 24;
        }
        c.mp3_bitrate = c.mp3_bitrate.clamp(128, 320);
        c.first_channel = c.first_channel.max(1);
        c.device = c.device.filter(|d| !d.trim().is_empty());
        c
    }

    /// Where recordings will be written.
    pub fn effective_folder(&self) -> PathBuf {
        self.folder.clone().unwrap_or_else(default_folder)
    }
}

/// The constant bitrates offered for MP3, in kbit/s.
pub const MP3_BITRATES: [u32; 6] = [128, 160, 192, 224, 256, 320];

/// The default recordings folder.
pub fn default_folder() -> PathBuf {
    let dirs = directories::UserDirs::new();
    let base = dirs
        .as_ref()
        .and_then(|d| d.audio_dir().map(PathBuf::from))
        .or_else(|| dirs.as_ref().map(|d| d.home_dir().join("Music")));
    base.unwrap_or_else(|| PathBuf::from("."))
        .join("Beat Link Trigger Recordings")
}

/// An audio input the recorder can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDevice {
    pub name: String,
    /// The most input channels it offers.
    pub channels: u16,
    pub default_rate: u32,
    /// Which of the usual rates (44.1 to 96 kHz) it supports.
    pub sample_rates: Vec<u32>,
    pub is_default: bool,
}

/// Input levels for meters.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Levels {
    /// The peak level of each channel (0.0 to 1.0) since levels were last read.
    pub peaks: [f32; 2],
    pub channels: u16,
    /// Samples at full scale so far.
    pub clipped: u64,
    /// How long the input has been completely silent, in seconds.
    pub silent_secs: f64,
    /// Seconds of audio the input skipped so far (recorded as silence). Anything
    /// here usually means a struggling USB connection to the audio interface.
    pub skipped_secs: f64,
}

/// What a finished recording produced.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingResult {
    pub audio_files: Vec<PathBuf>,
    pub tracklist_file: PathBuf,
    pub length_secs: f64,
    pub tracks: usize,
    /// Why the recording stopped, if it stopped on its own.
    pub error: Option<String>,
}

/// A snapshot of the recorder for displays.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecorderStatus {
    pub recording: bool,
    pub monitoring: bool,
    pub elapsed_secs: f64,
    pub audio_files: Vec<PathBuf>,
    pub tracklist_file: Option<PathBuf>,
    pub bytes_written: u64,
    /// For example "WAV, 48 kHz, 24-bit, stereo".
    pub format: String,
    /// For example "DJM-A9, channels 1-2".
    pub input: String,
    /// Seconds of audio replaced with silence because the computer fell behind.
    pub lost_secs: f64,
    /// Seconds of audio the input skipped, recorded as silence (see [`Levels::skipped_secs`]).
    pub skipped_secs: f64,
    /// The tracks played so far.
    pub tracks: Vec<Entry>,
    /// A problem with the input used for checking levels.
    pub monitor_error: Option<String>,
    /// The most recent finished recording.
    pub last_recording: Option<RecordingResult>,
}

/// Records sets. Owned by the application, which feeds it deck observations.
#[derive(Default)]
pub struct Recorder {
    session: Mutex<Option<Session>>,
    monitor: Mutex<Option<Monitor>>,
    last: Mutex<Option<RecordingResult>>,
}

impl Recorder {
    pub fn new() -> Recorder {
        Recorder::default()
    }

    /// The audio inputs on this computer.
    pub fn input_devices() -> Result<Vec<InputDevice>, String> {
        session::input_devices()
    }

    /// Start recording, returning the audio file's path. Does nothing (but return the
    /// path) when already recording.
    pub fn start(&self, config: &RecorderConfig) -> Result<PathBuf, String> {
        let mut session = self.session.lock();
        if let Some(s) = session.as_ref() {
            return Ok(s.audio_files().into_iter().next().unwrap_or_default());
        }
        // Release the input if its levels were being checked.
        self.monitor.lock().take();
        let s = Session::start(config)?;
        let path = s.audio_files().into_iter().next().unwrap_or_default();
        *session = Some(s);
        Ok(path)
    }

    /// Stop recording, finishing the files. Returns what was recorded, if anything.
    pub fn stop(&self) -> Option<RecordingResult> {
        let session = self.session.lock().take()?;
        let result = session.finish();
        *self.last.lock() = Some(result.clone());
        Some(result)
    }

    pub fn is_recording(&self) -> bool {
        self.session.lock().is_some()
    }

    /// Take in a deck's state for the tracklist (ignored when not recording).
    pub fn observe(&self, obs: &DeckObservation) {
        let mut session = self.session.lock();
        if let Some(s) = session.as_mut() {
            s.observe(obs);
        }
    }

    /// A player left the network.
    pub fn deck_lost(&self, player: u8) {
        if let Some(s) = self.session.lock().as_mut() {
            s.deck_lost(player);
        }
    }

    /// Finish a recording whose input was unplugged or whose disk filled up.
    fn reap(&self) {
        let failed = self.session.lock().as_ref().is_some_and(Session::failed);
        if failed {
            if let Some(result) = self.stop() {
                log::error!(
                    "Recording stopped early: {}",
                    result.error.as_deref().unwrap_or("unknown problem")
                );
            }
        }
    }

    /// The recorder's state, for displays. Also finishes a recording that failed.
    pub fn status(&self) -> RecorderStatus {
        self.reap();
        let mut status = RecorderStatus {
            last_recording: self.last.lock().clone(),
            ..Default::default()
        };
        if let Some(m) = self.monitor.lock().as_ref() {
            status.monitoring = true;
            status.input = m.input_label();
            status.monitor_error = m.error();
        }
        if let Some(s) = self.session.lock().as_ref() {
            status.recording = true;
            status.elapsed_secs = s.elapsed_secs();
            status.audio_files = s.audio_files();
            status.tracklist_file = Some(s.tracklist_path().to_path_buf());
            status.bytes_written = s.bytes_written();
            status.format = s.format().to_string();
            status.input = s.input().to_string();
            status.lost_secs = s.lost_secs();
            status.skipped_secs = s.skipped_secs();
            status.tracks = s.entries();
        }
        status
    }

    /// Input levels since the last call, while recording or checking levels. Meant for
    /// a single reader (the GUI's meters).
    pub fn levels(&self) -> Option<Levels> {
        if let Some(s) = self.session.lock().as_ref() {
            return Some(s.levels());
        }
        self.monitor.lock().as_ref().map(Monitor::levels)
    }

    /// Open the input just to show its levels, so the right channels can be chosen
    /// before recording.
    pub fn start_monitor(&self, config: &RecorderConfig) -> Result<(), String> {
        if self.is_recording() {
            return Ok(());
        }
        let mut monitor = self.monitor.lock();
        monitor.take();
        *monitor = Some(Monitor::open(config)?);
        Ok(())
    }

    pub fn stop_monitor(&self) {
        self.monitor.lock().take();
    }

    pub fn is_monitoring(&self) -> bool {
        self.monitor.lock().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_round_trips_and_fills_in_defaults() {
        let config: RecorderConfig =
            serde_json::from_str(r#"{"format": "flac", "device": "DJM-A9", "first-channel": 3}"#)
                .unwrap();
        assert_eq!(config.format, AudioFormat::Flac);
        assert_eq!(config.first_channel, 3);
        assert_eq!(config.bit_depth, 24);
        assert_eq!(config.min_play_seconds, 30);
        let text = serde_json::to_string(&config).unwrap();
        assert!(text.contains(r#""format":"flac""#), "{text}");
        assert_eq!(
            serde_json::from_str::<RecorderConfig>(&text).unwrap(),
            config
        );
    }

    #[test]
    fn hand_edited_values_are_brought_into_range() {
        let config = RecorderConfig {
            bit_depth: 20,
            mp3_bitrate: 999,
            first_channel: 0,
            device: Some("  ".into()),
            ..Default::default()
        };
        let n = config.normalized();
        assert_eq!(
            (n.bit_depth, n.mp3_bitrate, n.first_channel, n.device),
            (24, 320, 1, None)
        );
    }

    #[test]
    fn formats_parse_from_the_command_line() {
        assert_eq!("AIF".parse::<AudioFormat>(), Ok(AudioFormat::Aiff));
        assert_eq!(".mp3".parse::<AudioFormat>(), Ok(AudioFormat::Mp3));
        assert!("ogg".parse::<AudioFormat>().is_err());
        assert!(default_folder().ends_with("Beat Link Trigger Recordings"));
    }

    #[test]
    fn stopping_when_idle_does_nothing() {
        let r = Recorder::new();
        assert!(r.stop().is_none());
        assert!(!r.is_recording());
        assert!(r.levels().is_none());
        assert_eq!(r.status(), RecorderStatus::default());
    }
}
