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
use std::time::{Duration, Instant};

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

/// How long the input may deliver nothing before the recording counts as stopped.
/// cpal reports nothing when the default input is unplugged on macOS (and only a
/// backend-specific warning on ALSA), so the writer has to notice by itself.
const STALL: Duration = Duration::from_secs(5);

/// A longer wait than this between two looks at the input (the computer slept, or
/// the writer was held up) starts the stall wait again rather than counting.
const MAX_CHECK_GAP: Duration = Duration::from_secs(1);

/// Notices an input that stopped delivering audio without reporting an error.
#[derive(Debug)]
struct StallWatch {
    /// The input's frame count at the last look.
    frames: u64,
    /// When `frames` last changed.
    changed: Instant,
    /// When the input was last looked at.
    checked: Instant,
}

impl StallWatch {
    fn new(now: Instant) -> StallWatch {
        StallWatch {
            frames: 0,
            changed: now,
            checked: now,
        }
    }

    /// Whether the input, now at `frames`, has delivered nothing for [`STALL`]. The
    /// wait only starts once audio has arrived, since a stream can take a moment to
    /// start; stopping is the writer's business and never reaches here.
    fn stalled(&mut self, frames: u64, now: Instant) -> bool {
        let gap = now.saturating_duration_since(self.checked);
        self.checked = now;
        if frames == 0 || frames != self.frames || gap > MAX_CHECK_GAP {
            self.frames = frames;
            self.changed = now;
            return false;
        }
        now.saturating_duration_since(self.changed) >= STALL
    }
}

/// Move the audio waiting in the ring buffer into `scratch`, followed by silence for
/// audio the ring buffer had no room for: that was lost after what the buffer held, so
/// the silence goes after it and the file stays in step with the tracklist's clock.
/// `padded` is the dropped-frame count already made up for. Returns the frames of
/// silence added.
fn gather(
    consumer: &mut rtrb::Consumer<f32>,
    channels: usize,
    dropped: &AtomicU64,
    padded: &mut u64,
    scratch: &mut Vec<f32>,
) -> usize {
    scratch.clear();
    let available = consumer.slots() / channels * channels;
    if available > 0 {
        let chunk = consumer.read_chunk(available).expect("slots are available");
        let (a, b) = chunk.as_slices();
        scratch.extend_from_slice(a);
        scratch.extend_from_slice(b);
        chunk.commit_all();
    }
    // Read after the ring buffer, so a drop is never counted before the audio
    // that preceded it has been taken.
    let dropped = dropped.load(Ordering::Relaxed);
    if dropped <= *padded {
        return 0;
    }
    let frames = (dropped - *padded) as usize;
    *padded = dropped;
    scratch.resize(scratch.len() + frames * channels, 0.0);
    frames
}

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

    /// Mark the input as failed if it has stopped delivering audio without saying so
    /// (an unplugged default input on macOS), so the recorder finishes the files.
    fn watch_for_stall(&self, stall: &mut StallWatch) {
        let frames = self.input.frames.load(Ordering::Relaxed);
        if !stall.stalled(frames, Instant::now()) || self.input.failed.load(Ordering::SeqCst) {
            return;
        }
        log::error!(
            "The audio input has delivered nothing for {} s.",
            STALL.as_secs()
        );
        {
            let mut error = self.input.error.lock();
            if error.is_none() {
                *error =
                    Some("The audio input stopped delivering audio (was it unplugged?)".into());
            }
        }
        self.input.failed.store(true, Ordering::SeqCst);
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
        let mut stall = StallWatch::new(Instant::now());
        loop {
            let stopping = self.stop.load(Ordering::SeqCst);
            let silence = gather(
                &mut self.consumer,
                channels,
                &self.input.dropped,
                &mut padded,
                &mut scratch,
            );
            if silence > 0 {
                self.stats.padded.store(padded, Ordering::Relaxed);
                log::warn!("The recorder fell behind; {silence} frames of audio were replaced with silence.");
            }
            if scratch.is_empty() {
                if stopping {
                    return Ok(());
                }
                self.watch_for_stall(&mut stall);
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

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: Duration = Duration::from_millis(20);

    /// Look at the input every 20 ms for `looks` looks starting at `start`, with the
    /// frame count `frames(i)`; returns the first look that found a stall.
    fn first_stall(
        watch: &mut StallWatch,
        start: Instant,
        looks: u32,
        frames: impl Fn(u32) -> u64,
    ) -> Option<u32> {
        (0..looks).find(|&i| watch.stalled(frames(i), start + STEP * i))
    }

    #[test]
    fn stall_watch_waits_for_the_first_audio() {
        let start = Instant::now();
        let mut watch = StallWatch::new(start);
        assert_eq!(first_stall(&mut watch, start, 3000, |_| 0), None);
    }

    #[test]
    fn stall_watch_notices_an_input_that_stops_delivering() {
        let start = Instant::now();
        let mut watch = StallWatch::new(start);
        let stalled = first_stall(&mut watch, start, 1000, |_| 4800).expect("a stall");
        assert_eq!(STEP * stalled, STALL);
    }

    #[test]
    fn stall_watch_starts_again_whenever_audio_arrives() {
        let start = Instant::now();
        let mut watch = StallWatch::new(start);
        // Audio keeps coming for 4 s, then stops.
        let stalled =
            first_stall(&mut watch, start, 1000, |i| 480 * u64::from(i.min(200))).expect("a stall");
        assert_eq!(STEP * stalled, STEP * 200 + STALL);
    }

    #[test]
    fn stall_watch_ignores_a_long_wait_between_looks() {
        let start = Instant::now();
        let mut watch = StallWatch::new(start);
        assert!(!watch.stalled(4800, start));
        // The computer slept for a minute: that does not count as a stall.
        let woke = start + Duration::from_secs(60);
        assert!(!watch.stalled(4800, woke));
        let stalled = first_stall(&mut watch, woke, 1000, |_| 4800).expect("a stall");
        assert_eq!(STEP * stalled, STALL);
    }

    #[test]
    fn silence_for_dropped_audio_follows_the_buffered_audio() {
        let (mut producer, mut consumer) = rtrb::RingBuffer::<f32>::new(8);
        for sample in [0.1, 0.2, 0.3, 0.4, 0.5] {
            producer.push(sample).unwrap();
        }
        let dropped = AtomicU64::new(3);
        let mut padded = 1;
        let mut scratch = vec![9.0];
        let silence = gather(&mut consumer, 2, &dropped, &mut padded, &mut scratch);
        assert_eq!(silence, 2);
        assert_eq!(padded, 3);
        // Whole frames only: the odd sample waits for its partner.
        assert_eq!(scratch, [0.1, 0.2, 0.3, 0.4, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(consumer.slots(), 1);

        // Nothing new was dropped: no more silence.
        producer.push(0.6).unwrap();
        assert_eq!(
            gather(&mut consumer, 2, &dropped, &mut padded, &mut scratch),
            0
        );
        assert_eq!(scratch, [0.5, 0.6]);
        assert_eq!(
            gather(&mut consumer, 2, &dropped, &mut padded, &mut scratch),
            0
        );
        assert!(scratch.is_empty());
    }
}
