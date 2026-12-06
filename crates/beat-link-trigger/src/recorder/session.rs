//! One recording: the audio input, the thread that encodes it to disk, and the
//! tracklist written next to it.

use super::capture::{Capture, CaptureShared, CaptureSpec};
use super::encode::{AudioWriter, EncodeSettings};
use super::tracklist::{render_markdown, DeckObservation, Entry, RecordingSummary, Tracklist};
use super::{AudioFormat, InputDevice, Levels, RecorderConfig, RecordingResult};
use chrono::{DateTime, Local};
use parking_lot::Mutex;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// The audio inputs on this computer.
pub(super) fn input_devices() -> Result<Vec<InputDevice>, String> {
    super::capture::input_devices()
}

fn capture_spec(config: &RecorderConfig) -> CaptureSpec<'_> {
    CaptureSpec {
        device: config.device.as_deref(),
        first_channel: config.first_channel,
        channels: config.channels(),
        sample_rate: config.sample_rate,
        max_rate: (config.format == AudioFormat::Mp3).then_some(48_000),
    }
}

fn levels(capture: &Capture) -> Levels {
    Levels {
        peaks: capture.shared.take_peaks(),
        channels: capture.channels,
        clipped: capture.shared.clipped.load(Ordering::Relaxed),
        silent_secs: capture.silent_secs(),
        skipped_secs: capture.skipped_secs(),
    }
}

/// An input opened only to show its levels.
pub(super) struct Monitor(Capture);

impl Monitor {
    pub(super) fn open(config: &RecorderConfig) -> Result<Monitor, String> {
        Capture::open(&capture_spec(&config.normalized())).map(Monitor)
    }

    pub(super) fn levels(&self) -> Levels {
        levels(&self.0)
    }

    pub(super) fn input_label(&self) -> String {
        self.0.input_label()
    }

    pub(super) fn error(&self) -> Option<String> {
        self.0.shared.error.lock().clone()
    }
}

/// How often WAV and AIFF headers are brought up to date, in seconds of audio.
const CHECKPOINT_SECONDS: u64 = 5;

/// Progress reported by the writer thread.
#[derive(Debug, Default)]
struct WriterStats {
    bytes: AtomicU64,
    files: Mutex<Vec<PathBuf>>,
    /// Frames of silence written in place of audio the computer could not keep up with.
    padded: AtomicU64,
    error: Mutex<Option<String>>,
    failed: AtomicBool,
}

/// A recording in progress.
pub(super) struct Session {
    capture: Capture,
    writer: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    stats: Arc<WriterStats>,
    tracklist: Tracklist,
    summary: RecordingSummary,
    tracklist_path: PathBuf,
}

/// File names for a recording: `2026-12-04 21-30 Set.flac`, then `… part 2.flac` if
/// a WAV or AIFF has to be split, and `2026-12-04 21-30 Set.md` for the tracklist.
#[derive(Debug, Clone)]
struct Names {
    folder: PathBuf,
    stem: String,
    extension: &'static str,
}

impl Names {
    fn choose(folder: &Path, started: DateTime<Local>, name: &str, format: AudioFormat) -> Names {
        let name = sanitize(name);
        let base = format!(
            "{} {}",
            started.format("%Y-%m-%d %H-%M"),
            if name.is_empty() {
                "Set"
            } else {
                name.as_str()
            }
        );
        let taken = |stem: &str| {
            folder
                .join(format!("{stem}.{}", format.extension()))
                .exists()
                || folder.join(format!("{stem}.md")).exists()
        };
        let stem = std::iter::once(base.clone())
            .chain((2..).map(|n| format!("{base} {n}")))
            .find(|s| !taken(s))
            .expect("an unused name");
        Names {
            folder: folder.to_path_buf(),
            stem,
            extension: format.extension(),
        }
    }

    fn audio(&self, part: u32) -> PathBuf {
        if part <= 1 {
            self.folder
                .join(format!("{}.{}", self.stem, self.extension))
        } else {
            self.folder
                .join(format!("{} part {part}.{}", self.stem, self.extension))
        }
    }

    fn tracklist(&self) -> PathBuf {
        self.folder.join(format!("{}.md", self.stem))
    }
}

/// Make a recording name safe to use in a file name.
fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .to_string()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Write a file by renaming a finished temporary copy over it, so readers never see
/// half a tracklist.
fn write_atomically(path: &Path, contents: &str) -> io::Result<()> {
    let temp = path.with_extension("md.partial");
    fs::write(&temp, contents)?;
    fs::rename(&temp, path)
}

impl Session {
    pub(super) fn start(config: &RecorderConfig) -> Result<Session, String> {
        let config = config.normalized();
        let folder = config.folder.clone().unwrap_or_else(super::default_folder);
        fs::create_dir_all(&folder).map_err(|e| {
            format!(
                "Unable to create the recordings folder {}: {e}",
                folder.display()
            )
        })?;
        let mut capture = Capture::open(&capture_spec(&config))?;
        let settings = EncodeSettings {
            format: config.format,
            sample_rate: capture.sample_rate,
            channels: capture.channels,
            bits: config.bit_depth,
            mp3_kbps: config.mp3_bitrate,
        };
        let started = Local::now();
        let names = Names::choose(&folder, started, &config.name, config.format);
        let first = names.audio(1);
        let writer = AudioWriter::create(&first, &settings)
            .map_err(|e| format!("Unable to create {}: {e}", first.display()))?;
        let consumer = capture
            .take_consumer()
            .expect("a new capture has its consumer");
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(WriterStats {
            files: Mutex::new(vec![first.clone()]),
            ..Default::default()
        });
        let job = WriterJob {
            consumer,
            writer: Some(writer),
            settings,
            names: names.clone(),
            stop: stop.clone(),
            stats: stats.clone(),
            input: capture.shared.clone(),
        };
        let writer = thread::Builder::new()
            .name("Set recorder".into())
            .spawn(move || job.run())
            .map_err(|e| format!("Unable to start the recorder: {e}"))?;
        let summary = RecordingSummary {
            title: format!(
                "{} — {}",
                if config.name.trim().is_empty() {
                    "Set"
                } else {
                    config.name.trim()
                },
                started.format("%-d %B %Y")
            ),
            started,
            audio_files: vec![file_name(&first)],
            format: settings.describe(),
            input: capture.input_label(),
            length: None,
            notes: Vec::new(),
        };
        let session = Session {
            capture,
            writer: Some(writer),
            stop,
            stats,
            tracklist: Tracklist::new(config.min_play_seconds as f64, config.on_air_only),
            summary,
            tracklist_path: names.tracklist(),
        };
        session.write_tracklist();
        log::info!(
            "Recording {} ({}) from {}.",
            first.display(),
            session.summary.format,
            session.summary.input
        );
        Ok(session)
    }

    fn write_tracklist(&self) {
        let md = render_markdown(&self.summary, &self.tracklist.entries());
        if let Err(e) = write_atomically(&self.tracklist_path, &md) {
            log::error!(
                "Unable to write the tracklist {}: {e}",
                self.tracklist_path.display()
            );
        }
    }

    /// Keep the tracklist's list of audio files current (a WAV or AIFF may have been split).
    fn refresh_files(&mut self) -> bool {
        let files: Vec<String> = self
            .stats
            .files
            .lock()
            .iter()
            .map(|p| file_name(p))
            .collect();
        if files != self.summary.audio_files {
            self.summary.audio_files = files;
            return true;
        }
        false
    }

    pub(super) fn observe(&mut self, obs: &DeckObservation) {
        let changed = self
            .tracklist
            .update(self.capture.elapsed_secs(), Local::now(), obs);
        if self.refresh_files() || changed {
            self.write_tracklist();
        }
    }

    pub(super) fn deck_lost(&mut self, player: u8) {
        self.tracklist.deck_lost(player);
    }

    /// Whether the input or the writer stopped on its own.
    pub(super) fn failed(&self) -> bool {
        self.capture.shared.failed.load(Ordering::SeqCst)
            || self.stats.failed.load(Ordering::SeqCst)
    }

    fn error(&self) -> Option<String> {
        self.stats
            .error
            .lock()
            .clone()
            .or_else(|| self.capture.shared.error.lock().clone())
    }

    pub(super) fn levels(&self) -> Levels {
        levels(&self.capture)
    }

    pub(super) fn elapsed_secs(&self) -> f64 {
        self.capture.elapsed_secs()
    }

    pub(super) fn lost_secs(&self) -> f64 {
        self.stats.padded.load(Ordering::Relaxed) as f64 / f64::from(self.capture.sample_rate)
    }

    pub(super) fn skipped_secs(&self) -> f64 {
        self.capture.skipped_secs()
    }

    pub(super) fn bytes_written(&self) -> u64 {
        self.stats.bytes.load(Ordering::Relaxed)
    }

    pub(super) fn audio_files(&self) -> Vec<PathBuf> {
        self.stats.files.lock().clone()
    }

    pub(super) fn tracklist_path(&self) -> &Path {
        &self.tracklist_path
    }

    pub(super) fn format(&self) -> &str {
        &self.summary.format
    }

    pub(super) fn input(&self) -> &str {
        &self.summary.input
    }

    pub(super) fn entries(&self) -> Vec<Entry> {
        self.tracklist.entries()
    }

    /// Stop recording, finish the audio file(s) and write the final tracklist.
    pub(super) fn finish(mut self) -> RecordingResult {
        // Stop the input first so the writer can drain everything it delivered.
        self.capture.stop();
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.writer.take() {
            if handle.join().is_err() {
                *self.stats.error.lock() = Some("The recorder's writer thread crashed.".into());
            }
        }
        let length = self.capture.elapsed_secs();
        self.refresh_files();
        self.summary.length = Some(length);
        if self.capture.shared.frames.load(Ordering::Relaxed) == 0 && self.error().is_none() {
            // Stopped before the input delivered anything: an empty file only confuses players.
            for path in self.stats.files.lock().drain(..) {
                let _ = fs::remove_file(path);
            }
            self.summary.audio_files.clear();
            self.summary
                .notes
                .push("No audio arrived from the input, so no audio file was kept.".into());
        }
        let skipped = self.skipped_secs();
        if skipped > 0.0 {
            let gaps = self.capture.shared.gaps.load(Ordering::Relaxed);
            self.summary.notes.push(format!(
                "The input skipped {skipped:.1} s of audio in {gaps} place{}, recorded as silence so the times above still line up. \
                 Skipped audio usually means the USB connection to the audio interface is struggling: try another cable or port, \
                 avoid hubs, and close other apps using the interface.",
                if gaps == 1 { "" } else { "s" }
            ));
        }
        let lost = self.lost_secs();
        if lost > 0.0 {
            self.summary.notes.push(format!(
                "{lost:.1} s of audio could not be written in time and was replaced with silence, so the times above still line up."
            ));
        }
        let error = self.error();
        if let Some(e) = &error {
            self.summary
                .notes
                .push(format!("Recording stopped early: {e}"));
        }
        self.write_tracklist();
        let tracks = self.tracklist.entries().len();
        log::info!(
            "Finished recording {} ({}, {tracks} tracks).",
            self.tracklist_path.display(),
            super::tracklist::format_timestamp(length)
        );
        RecordingResult {
            audio_files: self.audio_files(),
            tracklist_file: self.tracklist_path.clone(),
            length_secs: length,
            tracks,
            error,
        }
    }
}

impl Drop for Session {
    /// A session dropped without [`Session::finish`] still lets its writer finish the file.
    fn drop(&mut self) {
        self.capture.stop();
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// The writer thread: drains the ring buffer into the audio file.
struct WriterJob {
    consumer: rtrb::Consumer<f32>,
    writer: Option<AudioWriter>,
    settings: EncodeSettings,
    names: Names,
    stop: Arc<AtomicBool>,
    stats: Arc<WriterStats>,
    input: Arc<CaptureShared>,
}

impl WriterJob {
    /// Log audio the input skipped since the last report.
    fn report_skipped(input: &CaptureShared, sample_rate: u32, reported: &mut u64) {
        let skipped = input.skipped.load(Ordering::Relaxed);
        if skipped > *reported {
            let secs = (skipped - *reported) as f64 / f64::from(sample_rate);
            *reported = skipped;
            log::warn!("The audio input skipped {secs:.2} s of audio in the last few seconds; recorded silence in its place.");
        }
    }

    fn run(mut self) {
        let result = self.pump();
        let finished = self.writer.take().map(|w| w.finish());
        let problem = match (result, finished) {
            (Err(e), _) | (_, Some(Err(e))) => Some(e),
            _ => None,
        };
        if let Some(e) = problem {
            log::error!("Recording stopped: {e}");
            *self.stats.error.lock() = Some(format!("Unable to write the recording: {e}"));
            self.stats.failed.store(true, Ordering::SeqCst);
        }
    }

    /// Copy audio to the writer until told to stop and the buffer is empty.
    fn pump(&mut self) -> io::Result<()> {
        let channels = usize::from(self.settings.channels);
        let checkpoint_every = u64::from(self.settings.sample_rate) * CHECKPOINT_SECONDS;
        let mut scratch: Vec<f32> = Vec::new();
        let mut since_checkpoint = 0u64;
        let mut padded = 0u64;
        let mut finished_bytes = 0u64;
        let mut skipped = 0u64;
        let mut part = 1;
        loop {
            let stopping = self.stop.load(Ordering::SeqCst);
            scratch.clear();
            // Audio the ring buffer had no room for is replaced with silence, so the
            // file stays in step with the tracklist's clock.
            let dropped = self.input.dropped.load(Ordering::Relaxed);
            if dropped > padded {
                let frames = (dropped - padded) as usize;
                padded = dropped;
                self.stats.padded.store(padded, Ordering::Relaxed);
                log::warn!("The recorder fell behind; {frames} frames of audio were replaced with silence.");
                scratch.resize(frames * channels, 0.0);
            }
            let available = self.consumer.slots() / channels * channels;
            if available > 0 {
                let chunk = self
                    .consumer
                    .read_chunk(available)
                    .expect("slots are available");
                let (a, b) = chunk.as_slices();
                scratch.extend_from_slice(a);
                scratch.extend_from_slice(b);
                chunk.commit_all();
            }
            if scratch.is_empty() {
                if stopping {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            let mut rest = scratch.as_slice();
            while !rest.is_empty() {
                let writer = self.writer.as_mut().expect("writer present while pumping");
                let frames = rest.len() / channels;
                let take = writer
                    .room_frames()
                    .map_or(frames, |room| frames.min(room as usize));
                if take == 0 {
                    // This WAV or AIFF is full: finish it and carry on in the next part.
                    part += 1;
                    let path = self.names.audio(part);
                    let next = AudioWriter::create(&path, &self.settings)?;
                    finished_bytes += self
                        .writer
                        .replace(next)
                        .expect("writer present")
                        .finish()?;
                    log::info!("Continuing the recording in {}.", path.display());
                    self.stats.files.lock().push(path);
                    continue;
                }
                writer.write(&rest[..take * channels])?;
                rest = &rest[take * channels..];
                since_checkpoint += take as u64;
                if since_checkpoint >= checkpoint_every {
                    since_checkpoint = 0;
                    writer.checkpoint()?;
                    Self::report_skipped(&self.input, self.settings.sample_rate, &mut skipped);
                }
                self.stats
                    .bytes
                    .store(finished_bytes + writer.bytes_written(), Ordering::Relaxed);
            }
        }
    }
}
