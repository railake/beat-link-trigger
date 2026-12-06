//! DVS (digital vinyl system) mode: control a player from a real turntable playing a
//! timecode record.
//!
//! The design follows djay Pro's DVS mode. Each turntable feeds a stereo pair of an
//! audio input. The timecode is decoded into speed, direction and needle position,
//! and those drive one of the simulator's players, so triggers, shows, the overlay
//! and Ableton Link all follow the turntable exactly as they would follow a CDJ.
//!
//! Control modes, as in djay Pro:
//! * **Absolute**: the player's position is the needle's position on the record.
//! * **Relative**: the record only supplies motion; the player moves from wherever it
//!   is. Cueing with the player's controls switches Absolute to Relative.
//! * **Internal**: the turntable is ignored and the player runs on its own.
//!
//! djay's fourth mode, Thru, passes the turntable's audio straight to the output.
//! Beat Link Trigger has no audio output, so it has no Thru mode.

#[cfg(feature = "dvs")]
pub mod audio;
pub mod calibration;
pub mod decoder;
pub mod format;
pub mod signal;

use std::collections::VecDeque;
use std::sync::Arc;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::simulator::{sample_tracks, Simulator};
use calibration::{CalibrationReport, CalibrationStep};
use decoder::{Decoder, Reading, Sensitivity};
use format::TimecodeFormat;

/// How the turntable controls the player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ControlMode {
    #[default]
    Absolute,
    Relative,
    Internal,
}

impl ControlMode {
    pub const ALL: [ControlMode; 3] = [ControlMode::Absolute, ControlMode::Relative, ControlMode::Internal];

    pub fn label(self) -> &'static str {
        match self {
            ControlMode::Absolute => "Absolute",
            ControlMode::Relative => "Relative",
            ControlMode::Internal => "Internal",
        }
    }
}

/// Saved DVS settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct DvsConfig {
    /// Start DVS when the program starts.
    pub enabled: bool,
    /// Audio input device name; `None` for the system default.
    pub device: Option<String>,
    /// The first (left) channel of the pair the turntable is plugged into, from 0.
    pub left_channel: u16,
    /// Timecode format identifier (see [`format::FORMATS`]).
    pub format: String,
    pub mode: ControlMode,
    pub sensitivity: Sensitivity,
    /// Vector length below which the input counts as silence (set by calibration).
    pub noise_threshold: f32,
    pub swap_channels: bool,
    /// In Relative mode, dropping the needle somewhere else jumps the player by the
    /// same amount.
    pub needle_drop_in_relative: bool,
}

impl Default for DvsConfig {
    fn default() -> Self {
        DvsConfig {
            enabled: false,
            device: None,
            left_channel: 0,
            format: format::default_format().id.into(),
            mode: ControlMode::Absolute,
            sensitivity: Sensitivity::Recommended,
            noise_threshold: 0.01,
            swap_channels: false,
            needle_drop_in_relative: true,
        }
    }
}

impl DvsConfig {
    pub fn is_default(&self) -> bool {
        *self == DvsConfig::default()
    }

    pub fn format(&self) -> &'static TimecodeFormat {
        TimecodeFormat::by_id(&self.format).unwrap_or_else(format::default_format)
    }
}

/// What to do to the player for one block of audio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeckCommand {
    pub playing: bool,
    pub pitch_percent: f64,
    pub position_ms: f64,
}

/// Applies the control mode to decoder readings.
#[derive(Debug, Default)]
pub struct DeckController {
    /// The mode in effect, which can differ from the configured mode after a cue jump.
    pub mode: ControlMode,
    last_absolute: Option<f64>,
    last_set_ms: Option<f64>,
}

/// How far (ms) the player can move without us before we treat it as a cue jump.
const CUE_JUMP_MS: f64 = 250.0;
/// How far (s) the needle must jump to count as a needle drop.
const NEEDLE_DROP_S: f64 = 1.0;

impl DeckController {
    pub fn new(mode: ControlMode) -> Self {
        DeckController {
            mode,
            ..DeckController::default()
        }
    }

    /// Work out the player's new state. `deck_ms` is where the player is now, and
    /// `track_ms` the length of its track (0 if unknown).
    pub fn apply(&mut self, r: &Reading, needle_drop_in_relative: bool, deck_ms: f64, track_ms: f64) -> Option<DeckCommand> {
        if self.mode == ControlMode::Internal {
            self.last_set_ms = None;
            self.last_absolute = None;
            return None;
        }
        if let Some(set) = self.last_set_ms {
            if (deck_ms - set).abs() > CUE_JUMP_MS && self.mode == ControlMode::Absolute {
                // Someone cued the player. Keep the new spot by following the record
                // relatively from here, as djay and Serato do.
                self.mode = ControlMode::Relative;
            }
        }
        let moved_ms = r.speed * r.duration * 1000.0;
        // Keep the last locked absolute across unlock gaps so a needle drop that
        // loses lock for a few cycles can still be detected when lock returns.
        let absolute = if r.locked { r.position } else { None };
        let mut position = match (self.mode, absolute) {
            (ControlMode::Absolute, Some(abs)) => abs * 1000.0,
            _ => {
                let mut p = deck_ms + moved_ms;
                if let (true, Some(abs), Some(prev)) = (needle_drop_in_relative, absolute, self.last_absolute) {
                    let jump = (abs - prev) - r.speed * r.duration;
                    if jump.abs() > NEEDLE_DROP_S {
                        p += jump * 1000.0;
                    }
                }
                p
            }
        };
        if let Some(abs) = absolute {
            self.last_absolute = Some(abs);
        }
        position = if track_ms > 0.0 { position.clamp(0.0, track_ms) } else { position.max(0.0) };
        self.last_set_ms = Some(position);
        // Reverse and backspin still count as playing; pitch magnitude follows |speed|.
        let moving = r.signal && r.speed.abs() > 0.05;
        let playing = moving;
        let pitch_percent = if moving {
            ((r.speed.abs() - 1.0) * 100.0).clamp(-100.0, 100.0)
        } else {
            0.0
        };
        Some(DeckCommand {
            playing,
            pitch_percent,
            position_ms: position,
        })
    }
}

/// A calibration step in progress or finished.
#[derive(Debug, Clone, PartialEq)]
pub enum Calibration {
    Listening(CalibrationStep),
    Finished(CalibrationStep, CalibrationReport),
}

/// What the DVS window shows.
#[derive(Debug, Clone, Default)]
pub struct DvsStatus {
    pub running: bool,
    /// The audio input is being opened.
    pub starting: bool,
    pub device: Option<String>,
    pub sample_rate: Option<f64>,
    /// The simulated player the turntable drives.
    pub player: Option<u8>,
    pub reading: Reading,
    /// The mode in effect (a cue jump can switch Absolute to Relative).
    pub mode: ControlMode,
    /// Recent left/right samples, for the scope.
    pub scope: VecDeque<(f32, f32)>,
    pub calibration: Option<Calibration>,
    pub error: Option<String>,
}

impl DvsStatus {
    /// Seconds of timecode left on the record, once the position is known.
    pub fn remaining_on_record(&self, format: &TimecodeFormat) -> Option<f64> {
        self.reading.position.map(|p| (format.length_seconds() - p).max(0.0))
    }
}

const SCOPE_POINTS: usize = 400;

struct Inner {
    decoder: Option<Decoder>,
    sample_rate: f64,
    controller: DeckController,
    configured_mode: ControlMode,
    capture: Option<(CalibrationStep, Vec<f32>)>,
    status: DvsStatus,
    /// The audio run whose blocks are accepted; blocks still queued from a stopped
    /// run are ignored so they can't grab the player again.
    run: Option<u64>,
}

/// Runs DVS: decodes turntable audio and drives a simulated player.
pub struct DvsEngine {
    simulator: Arc<Simulator>,
    config: Mutex<DvsConfig>,
    inner: Mutex<Inner>,
    #[cfg(feature = "dvs")]
    stream: Mutex<Option<audio::InputStream>>,
}

impl DvsEngine {
    pub fn new(simulator: Arc<Simulator>, config: DvsConfig) -> Arc<DvsEngine> {
        let mode = config.mode;
        Arc::new(DvsEngine {
            simulator,
            config: Mutex::new(config),
            inner: Mutex::new(Inner {
                decoder: None,
                sample_rate: 0.0,
                controller: DeckController::new(mode),
                configured_mode: mode,
                capture: None,
                status: DvsStatus { mode, ..DvsStatus::default() },
                run: None,
            }),
            #[cfg(feature = "dvs")]
            stream: Mutex::new(None),
        })
    }

    pub fn config(&self) -> DvsConfig {
        self.config.lock().clone()
    }

    pub fn set_config(&self, config: DvsConfig) {
        *self.config.lock() = config;
    }

    /// Change the settings in place, so concurrent changes (such as calibration
    /// saving a noise threshold) aren't lost.
    pub fn update_config(&self, f: impl FnOnce(&mut DvsConfig)) {
        f(&mut self.config.lock());
    }

    pub fn status(&self) -> DvsStatus {
        self.inner.lock().status.clone()
    }

    /// Choose the control mode now (also saved as the configured mode).
    pub fn set_mode(&self, mode: ControlMode) {
        self.config.lock().mode = mode;
        let mut inner = self.inner.lock();
        inner.configured_mode = mode;
        inner.controller = DeckController::new(mode);
        inner.status.mode = mode;
        if mode == ControlMode::Internal {
            if let Some(n) = inner.status.player {
                self.simulator.update(n, |p| p.externally_driven = false);
            }
        }
    }

    /// Listen for a calibration step; the result appears in [`DvsStatus::calibration`].
    pub fn calibrate(&self, step: CalibrationStep) {
        let mut inner = self.inner.lock();
        inner.capture = Some((step, Vec::new()));
        inner.status.calibration = Some(Calibration::Listening(step));
    }

    /// Decode a block of interleaved stereo audio and update the player.
    pub fn feed(&self, frames: &[f32], sample_rate: f64) {
        self.feed_run(None, frames, sample_rate);
    }

    /// Like [`DvsEngine::feed`], but only while audio run `run` is current.
    fn feed_run(&self, run: Option<u64>, frames: &[f32], sample_rate: f64) {
        if sample_rate <= 0.0 || !sample_rate.is_finite() {
            return;
        }
        let config = self.config();
        let format = config.format();
        let mut inner = self.inner.lock();
        let inner = &mut *inner;
        if run.is_some() && run != inner.run {
            return;
        }
        let stale = inner.decoder.as_ref().map(|d| !std::ptr::eq(d.format(), format)).unwrap_or(true) || inner.sample_rate != sample_rate;
        if stale {
            inner.decoder = Some(Decoder::new(format, sample_rate));
            inner.sample_rate = sample_rate;
            inner.status.sample_rate = Some(sample_rate);
        }
        if inner.configured_mode != config.mode {
            inner.configured_mode = config.mode;
            inner.controller = DeckController::new(config.mode);
        }
        let Some(decoder) = inner.decoder.as_mut() else { return };
        decoder.noise_threshold = config.noise_threshold;
        decoder.swap_channels = config.swap_channels;
        decoder.set_sensitivity(config.sensitivity);
        let reading = decoder.process(frames);
        inner.status.reading = reading;

        let step = (frames.len() / 2 / 64).max(1) * 2;
        for f in frames.chunks_exact(2).step_by(step / 2) {
            if inner.status.scope.len() >= SCOPE_POINTS {
                inner.status.scope.pop_front();
            }
            inner.status.scope.push_back((f[0], f[1]));
        }

        self.capture_calibration(inner, frames, sample_rate, &config);
        self.drive_player(inner, &reading, &config);
    }

    fn capture_calibration(&self, inner: &mut Inner, frames: &[f32], sample_rate: f64, config: &DvsConfig) {
        let Some((step, buf)) = inner.capture.as_mut() else { return };
        buf.extend_from_slice(frames);
        if (buf.len() / 2) < (calibration::STEP_SECONDS * sample_rate) as usize {
            return;
        }
        let step = *step;
        let report = match step {
            CalibrationStep::Stopped => calibration::calibrate_stopped(buf, sample_rate),
            CalibrationStep::Playing => {
                calibration::calibrate_playing(buf, sample_rate, config.format(), config.noise_threshold, config.swap_channels)
            }
        };
        if let Some(t) = report.noise_threshold {
            self.config.lock().noise_threshold = t;
        }
        inner.capture = None;
        inner.status.calibration = Some(Calibration::Finished(step, report));
    }

    fn drive_player(&self, inner: &mut Inner, reading: &Reading, config: &DvsConfig) {
        if inner.controller.mode == ControlMode::Internal {
            inner.status.mode = ControlMode::Internal;
            // Hand the player back (the mode may have changed through the settings).
            if let Some(n) = inner.status.player {
                if self.simulator.player(n).map(|p| p.externally_driven).unwrap_or(false) {
                    self.simulator.update(n, |p| p.externally_driven = false);
                }
            }
            return;
        }
        let n = match inner.status.player.filter(|n| self.simulator.player(*n).is_some()) {
            Some(n) => n,
            None => match self.simulator.add_player() {
                Some(n) => {
                    self.simulator.update(n, |p| {
                        p.track = Some(usize::from(n - 1) % sample_tracks().len().max(1));
                        p.playing = false;
                    });
                    n
                }
                None => {
                    inner.status.error = Some("All six simulated players are in use, so there is none for the turntable.".into());
                    return;
                }
            },
        };
        inner.status.player = Some(n);
        // A free player clears a prior "all players in use" sticky error.
        if inner.status.error.as_deref() == Some("All six simulated players are in use, so there is none for the turntable.") {
            inner.status.error = None;
        }
        let Some(player) = self.simulator.player(n) else { return };
        let track_ms = player
            .track_data()
            .and_then(|t| t.metadata.as_ref().map(|m| f64::from(m.duration) * 1000.0))
            .unwrap_or(0.0);
        let command = inner.controller.apply(reading, config.needle_drop_in_relative, player.position_ms, track_ms);
        inner.status.mode = inner.controller.mode;
        if let Some(c) = command {
            self.simulator.update(n, |p| {
                p.externally_driven = true;
                p.playing = c.playing;
                p.pitch_percent = c.pitch_percent;
                p.position_ms = c.position_ms;
            });
        }
    }

    /// Release the player and forget decoder state.
    fn release(&self) {
        let mut inner = self.inner.lock();
        inner.run = None;
        if let Some(n) = inner.status.player.take() {
            self.simulator.update(n, |p| {
                p.externally_driven = false;
                p.playing = false;
            });
        }
        inner.decoder = None;
        inner.capture = None;
        inner.status.running = false;
        inner.status.device = None;
        inner.status.reading = Reading::default();
        inner.status.scope.clear();
    }
}

#[cfg(feature = "dvs")]
static RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[cfg(feature = "dvs")]
impl DvsEngine {
    /// Open the configured audio input and start following the turntable. Opening a
    /// device can take a while (or wait for the user to grant microphone access), so
    /// interfaces should use [`DvsEngine::start_in_background`].
    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        self.stop();
        let config = self.config();
        let (blocks_tx, blocks_rx) = crossbeam_channel::bounded::<audio::Block>(64);
        let (errors_tx, errors_rx) = crossbeam_channel::bounded::<String>(8);
        let stream = match audio::start(config.device.as_deref(), config.left_channel, blocks_tx, errors_tx) {
            Ok(s) => s,
            Err(e) => {
                let mut inner = self.inner.lock();
                inner.status.error = Some(e.clone());
                inner.status.starting = false;
                return Err(e);
            }
        };
        let run = RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        {
            let mut inner = self.inner.lock();
            inner.run = Some(run);
            inner.status.running = true;
            inner.status.starting = false;
            inner.status.device = Some(stream.device.name.clone());
            inner.status.error = None;
        }
        let weak = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("DVS decoder".into())
            .spawn(move || loop {
                // Ends when the stream is dropped, which closes the block channel.
                let block = blocks_rx.recv_timeout(std::time::Duration::from_millis(500));
                let Some(engine) = weak.upgrade() else { break };
                if let Ok(e) = errors_rx.try_recv() {
                    log::warn!("DVS audio input: {e}");
                    let mut inner = engine.inner.lock();
                    if inner.run == Some(run) {
                        inner.status.error = Some(e);
                    }
                }
                match block {
                    Ok(b) => {
                        // Successful audio clears sticky timeout / device errors; drive_player
                        // re-sets "all players in use" if that is still true.
                        {
                            let mut inner = engine.inner.lock();
                            if inner.run == Some(run) {
                                inner.status.error = None;
                            }
                        }
                        engine.feed_run(Some(run), &b.frames, b.sample_rate);
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        let mut inner = engine.inner.lock();
                        if inner.run == Some(run) && inner.status.error.is_none() {
                            inner.status.error = Some("No audio is arriving from the input.".into());
                        }
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                }
            })
            .map_err(|e| format!("Unable to start the DVS decoder: {e}"))?;
        *self.stream.lock() = Some(stream);
        log::info!("DVS started on {}", self.status().device.unwrap_or_default());
        Ok(())
    }

    /// Start on another thread; progress and errors appear in [`DvsEngine::status`].
    pub fn start_in_background(self: &Arc<Self>) {
        self.inner.lock().status.starting = true;
        let engine = self.clone();
        let spawned = std::thread::Builder::new().name("DVS start".into()).spawn(move || {
            if let Err(e) = engine.start() {
                log::error!("Unable to start DVS: {e}");
            }
        });
        if let Err(e) = spawned {
            let mut inner = self.inner.lock();
            inner.status.starting = false;
            inner.status.error = Some(format!("Unable to start DVS: {e}"));
        }
    }

    /// Stop listening and hand the player back to the simulator.
    pub fn stop(&self) {
        let stream = self.stream.lock().take();
        drop(stream);
        self.release();
    }
}

#[cfg(not(feature = "dvs"))]
impl DvsEngine {
    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        let e = "This build of Beat Link Trigger has no audio input support (the \"dvs\" feature is off).".to_string();
        self.inner.lock().status.error = Some(e.clone());
        Err(e)
    }

    pub fn start_in_background(self: &Arc<Self>) {
        let _ = self.start();
    }

    pub fn stop(&self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::signal::TimecodeGenerator;
    use super::*;

    const RATE: f64 = 48_000.0;

    fn engine(mode: ControlMode) -> (Arc<Simulator>, Arc<DvsEngine>) {
        let sim = Simulator::start(Arc::new(|_| {}));
        let config = DvsConfig { mode, ..DvsConfig::default() };
        (sim.clone(), DvsEngine::new(sim, config))
    }

    fn play(e: &DvsEngine, g: &mut TimecodeGenerator, seconds: f64, speed: f64) {
        for _ in 0..(seconds / 0.01) as usize {
            e.feed(&g.take(0.01, speed), RATE);
        }
    }

    #[test]
    fn absolute_mode_puts_the_player_where_the_needle_is() {
        let (sim, e) = engine(ControlMode::Absolute);
        let mut g = TimecodeGenerator::new(format::default_format(), RATE, 42.0);
        g.level = 0.4;
        play(&e, &mut g, 0.5, 1.0);
        let n = e.status().player.expect("a player is assigned");
        let p = sim.player(n).unwrap();
        assert!(p.externally_driven && p.playing);
        assert!(
            (p.position_ms - g.seconds() * 1000.0).abs() < 20.0,
            "player at {}, needle at {}",
            p.position_ms,
            g.seconds() * 1000.0
        );
        assert!(p.pitch_percent.abs() < 1.0);
        sim.stop();
    }

    #[test]
    fn relative_mode_follows_motion_not_position() {
        let (sim, e) = engine(ControlMode::Relative);
        let mut g = TimecodeGenerator::new(format::default_format(), RATE, 100.0);
        g.level = 0.4;
        play(&e, &mut g, 0.1, 1.0);
        let n = e.status().player.unwrap();
        sim.update(n, |p| p.position_ms = 5_000.0);
        play(&e, &mut g, 1.0, 1.08);
        let p = sim.player(n).unwrap();
        assert!((p.position_ms - 6_080.0).abs() < 40.0, "player at {}", p.position_ms);
        assert!((p.pitch_percent - 8.0).abs() < 1.0);
        sim.stop();
    }

    #[test]
    fn cueing_switches_absolute_to_relative() {
        let (sim, e) = engine(ControlMode::Absolute);
        let mut g = TimecodeGenerator::new(format::default_format(), RATE, 20.0);
        g.level = 0.4;
        play(&e, &mut g, 0.3, 1.0);
        let n = e.status().player.unwrap();
        sim.update(n, |p| p.position_ms = 60_000.0);
        play(&e, &mut g, 0.5, 1.0);
        assert_eq!(e.status().mode, ControlMode::Relative);
        let p = sim.player(n).unwrap();
        assert!((p.position_ms - 60_500.0).abs() < 60.0, "player at {}", p.position_ms);
        sim.stop();
    }

    #[test]
    fn needle_lift_stops_the_player_where_it_was() {
        let (sim, e) = engine(ControlMode::Absolute);
        let mut g = TimecodeGenerator::new(format::default_format(), RATE, 30.0);
        g.level = 0.4;
        play(&e, &mut g, 0.3, 1.0);
        let n = e.status().player.unwrap();
        for _ in 0..30 {
            e.feed(&vec![0.0; 960], RATE);
        }
        let p = sim.player(n).unwrap();
        assert!(!p.playing);
        assert!((p.position_ms - 30_300.0).abs() < 60.0, "player at {}", p.position_ms);
        sim.stop();
    }

    #[test]
    fn internal_mode_leaves_the_player_alone() {
        let (sim, e) = engine(ControlMode::Internal);
        let mut g = TimecodeGenerator::new(format::default_format(), RATE, 30.0);
        play(&e, &mut g, 0.2, 1.0);
        assert_eq!(e.status().player, None);
        assert!(sim.players().is_empty());
        sim.stop();
    }

    #[test]
    fn blocks_from_a_stopped_run_are_ignored() {
        let (sim, e) = engine(ControlMode::Absolute);
        e.inner.lock().run = Some(7);
        let mut g = TimecodeGenerator::new(format::default_format(), RATE, 42.0);
        g.level = 0.4;
        e.feed_run(Some(7), &g.take(0.05, 1.0), RATE);
        assert!(e.status().player.is_some());
        e.stop();
        e.feed_run(Some(7), &g.take(0.05, 1.0), RATE);
        assert_eq!(e.status().player, None);
        assert!(sim.players().iter().all(|p| !p.externally_driven));
        sim.stop();
    }

    #[test]
    fn internal_mode_from_settings_releases_the_player() {
        let (sim, e) = engine(ControlMode::Absolute);
        let mut g = TimecodeGenerator::new(format::default_format(), RATE, 42.0);
        g.level = 0.4;
        play(&e, &mut g, 0.1, 1.0);
        let n = e.status().player.unwrap();
        e.update_config(|c| c.mode = ControlMode::Internal);
        play(&e, &mut g, 0.02, 1.0);
        assert!(!sim.player(n).unwrap().externally_driven);
        sim.stop();
    }

    #[test]
    fn calibration_sets_noise_threshold() {
        let (sim, e) = engine(ControlMode::Absolute);
        e.calibrate(CalibrationStep::Stopped);
        let hiss: Vec<f32> = (0..960).map(|i| ((i * 7919 % 101) as f32 / 101.0 - 0.5) * 0.004).collect();
        for _ in 0..110 {
            e.feed(&hiss, RATE);
        }
        match e.status().calibration {
            Some(Calibration::Finished(CalibrationStep::Stopped, r)) => assert!(r.passed()),
            other => panic!("calibration not finished: {other:?}"),
        }
        assert_ne!(e.config().noise_threshold, DvsConfig::default().noise_threshold);
        sim.stop();
    }

    #[test]
    fn config_round_trips_through_json() {
        let c = DvsConfig {
            enabled: true,
            device: Some("Audio 8 DJ".into()),
            left_channel: 2,
            mode: ControlMode::Relative,
            ..DvsConfig::default()
        };
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.contains("\"left-channel\":2"));
        assert_eq!(serde_json::from_str::<DvsConfig>(&json).unwrap(), c);
        assert_eq!(serde_json::from_str::<DvsConfig>("{}").unwrap(), DvsConfig::default());
    }

    #[test]
    fn relative_needle_drop_jumps_after_unlock_gap() {
        let (sim, e) = engine(ControlMode::Relative);
        let mut g = TimecodeGenerator::new(format::default_format(), RATE, 20.0);
        g.level = 0.4;
        play(&e, &mut g, 0.4, 1.0);
        let n = e.status().player.unwrap();
        sim.update(n, |p| p.position_ms = 10_000.0);
        // Lift (silence unlocks) then drop farther along the record.
        for _ in 0..20 {
            e.feed(&vec![0.0; 960], RATE);
        }
        let mut g2 = TimecodeGenerator::new(format::default_format(), RATE, 40.0);
        g2.level = 0.4;
        play(&e, &mut g2, 0.5, 1.0);
        let p = sim.player(n).unwrap();
        // ~20s needle jump from the last locked absolute, plus a little play after lock.
        assert!(
            (p.position_ms - 30_000.0).abs() < 500.0,
            "expected ~30s after drop, got {}ms",
            p.position_ms
        );
        sim.stop();
    }

    #[test]
    fn reverse_play_keeps_the_player_playing() {
        let (sim, e) = engine(ControlMode::Relative);
        let mut g = TimecodeGenerator::new(format::default_format(), RATE, 40.0);
        g.level = 0.4;
        play(&e, &mut g, 0.2, 1.0);
        let n = e.status().player.unwrap();
        sim.update(n, |p| p.position_ms = 20_000.0);
        play(&e, &mut g, 0.3, -1.0);
        let p = sim.player(n).unwrap();
        assert!(p.playing, "reverse motion should still report playing");
        assert!(p.pitch_percent.abs() < 2.0);
        assert!(p.position_ms < 20_000.0, "playhead should move backward, got {}", p.position_ms);
        sim.stop();
    }
}
