//! Turntable calibration, following the two steps djay Pro walks through: listen to
//! the stopped record to measure the noise floor, then to the record playing at ±0%
//! to check the signal. Each problem found is reported with advice on fixing it.

use serde::{Deserialize, Serialize};

use super::decoder::Decoder;
use super::format::TimecodeFormat;

/// Seconds of audio each calibration step listens to.
pub const STEP_SECONDS: f64 = 1.0;

/// Which calibration step is being run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CalibrationStep {
    /// Needle on the record, platter stopped.
    Stopped,
    /// Needle on the record, pitch at ±0%, playing.
    Playing,
}

impl CalibrationStep {
    pub fn instruction(self) -> &'static str {
        match self {
            CalibrationStep::Stopped => "Leave the needle on the record, stop playback and wait for the platter to come to a complete halt.",
            CalibrationStep::Playing => "Put the needle on the record, set your pitch to ±0% and press play.",
        }
    }
}

/// A problem with the turntable setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CalibrationIssue {
    NoSignal,
    NoSignalLeft,
    NoSignalRight,
    LowSignal,
    Clipping,
    InsufficientHeadroom,
    Mono,
    LeftRightFlipped,
    InvalidSignal,
    ExcessiveNoise,
    LowFrequencyInterference,
}

impl CalibrationIssue {
    /// Whether the setup can't be used until this is fixed.
    pub fn is_critical(self) -> bool {
        !matches!(
            self,
            CalibrationIssue::InsufficientHeadroom | CalibrationIssue::LowSignal | CalibrationIssue::LowFrequencyInterference
        )
    }

    pub fn advice(self) -> &'static str {
        match self {
            CalibrationIssue::NoSignal => "No signal. Check your RCA cables and make sure the inputs are set up for Line or Phono correctly.",
            CalibrationIssue::NoSignalLeft => "No signal from the left channel. Check your RCA cables.",
            CalibrationIssue::NoSignalRight => "No signal from the right channel. Check your RCA cables.",
            CalibrationIssue::LowSignal => "Low signal. Make sure the record is playing, check your RCA cables and the Line/Phono setting.",
            CalibrationIssue::Clipping => "The signal is clipping. Make sure the Line/Phono setting is correct, or turn the input trim down.",
            CalibrationIssue::InsufficientHeadroom => "The signal is very loud and might clip when scratching. Reduce the input trim or use a cartridge with lower output.",
            CalibrationIssue::Mono => "The signal is mono. Check your hardware: timecode needs both channels.",
            CalibrationIssue::LeftRightFlipped => "Left and right are reversed. Swap the RCA plugs, or turn on Swap Channels.",
            CalibrationIssue::InvalidSignal => "No control signal detected. Check the record's RPM, that the pitch is at ±0%, the tonearm balance, the needle and record for wear, and that the right timecode format is selected.",
            CalibrationIssue::ExcessiveNoise => "Excessive noise. Make sure the record is stopped, and that the turntable is grounded and isolated from speaker vibrations.",
            CalibrationIssue::LowFrequencyInterference => "Low frequency interference. Check that the turntable is grounded and isolated from speaker vibrations.",
        }
    }
}

/// What a calibration step found.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CalibrationReport {
    pub issues: Vec<CalibrationIssue>,
    /// The noise threshold to use (set by the stopped step).
    pub noise_threshold: Option<f32>,
    /// Speed measured in the playing step (should be close to 1.0).
    pub measured_speed: Option<f64>,
    /// RMS level of the louder channel.
    pub level: f32,
}

impl CalibrationReport {
    pub fn passed(&self) -> bool {
        !self.issues.iter().any(|i| i.is_critical())
    }
}

struct Stats {
    rms: [f64; 2],
    peak: f64,
    correlation: f64,
    low_frequency_share: f64,
}

fn stats(frames: &[f32], sample_rate: f64) -> Stats {
    let n = (frames.len() / 2).max(1) as f64;
    let mut sum = [0.0f64; 2];
    let mut sq = [0.0f64; 2];
    let mut cross = 0.0;
    let mut peak = 0.0f64;
    for f in frames.chunks_exact(2) {
        for c in 0..2 {
            let x = f64::from(f[c]);
            sum[c] += x;
            sq[c] += x * x;
            peak = peak.max(x.abs());
        }
        cross += f64::from(f[0]) * f64::from(f[1]);
    }
    let mean = [sum[0] / n, sum[1] / n];
    let var = [(sq[0] / n - mean[0] * mean[0]).max(0.0), (sq[1] / n - mean[1] * mean[1]).max(0.0)];
    let cov = cross / n - mean[0] * mean[1];
    let correlation = if var[0] > 0.0 && var[1] > 0.0 { cov / (var[0] * var[1]).sqrt() } else { 0.0 };

    // Share of energy below about 100 Hz (rumble, hum, feedback), from a one-pole
    // low-pass filter on the sum of the channels.
    let a = 1.0 - (-std::f64::consts::TAU * 100.0 / sample_rate).exp();
    let (mut lp, mut low, mut all) = (0.0, 0.0, 0.0);
    for f in frames.chunks_exact(2) {
        let x = f64::from(f[0]) + f64::from(f[1]);
        lp += a * (x - lp);
        low += lp * lp;
        all += x * x;
    }
    let low_frequency_share = if all > 0.0 { low / all } else { 0.0 };
    Stats {
        rms: [var[0].sqrt(), var[1].sqrt()],
        peak,
        correlation,
        low_frequency_share,
    }
}

const SILENT: f64 = 0.001;
const LOW: f64 = 0.02;
const HEADROOM: f64 = 0.7;
const CLIP: f64 = 0.99;
const NOISY: f64 = 0.03;

/// Check the noise floor with the record stopped.
pub fn calibrate_stopped(frames: &[f32], sample_rate: f64) -> CalibrationReport {
    let s = stats(frames, sample_rate);
    let noise = s.rms[0].max(s.rms[1]);
    let mut issues = Vec::new();
    if noise > NOISY {
        issues.push(CalibrationIssue::ExcessiveNoise);
    }
    if noise > SILENT && s.low_frequency_share > 0.5 {
        issues.push(CalibrationIssue::LowFrequencyInterference);
    }
    // The decoder compares vector length (√2 × channel RMS for noise on both
    // channels) against the threshold; leave a margin over the measured floor.
    let threshold = (noise * std::f64::consts::SQRT_2 * 2.5).clamp(0.002, 0.2) as f32;
    CalibrationReport {
        issues,
        noise_threshold: Some(threshold),
        measured_speed: None,
        level: noise as f32,
    }
}

/// Check the signal with the record playing at ±0%.
///
/// `swap_channels` must match the live decoder setting so a corrected cable swap
/// is not reported as a critical left/right flip.
pub fn calibrate_playing(
    frames: &[f32],
    sample_rate: f64,
    format: &'static TimecodeFormat,
    noise_threshold: f32,
    swap_channels: bool,
) -> CalibrationReport {
    let s = stats(frames, sample_rate);
    let level = s.rms[0].max(s.rms[1]);
    let mut issues = Vec::new();
    match (s.rms[0] < SILENT, s.rms[1] < SILENT) {
        (true, true) => issues.push(CalibrationIssue::NoSignal),
        (true, false) => issues.push(CalibrationIssue::NoSignalLeft),
        (false, true) => issues.push(CalibrationIssue::NoSignalRight),
        (false, false) => {}
    }
    if issues.is_empty() {
        if s.peak >= CLIP {
            issues.push(CalibrationIssue::Clipping);
        } else if s.peak > HEADROOM {
            issues.push(CalibrationIssue::InsufficientHeadroom);
        }
        if level < LOW {
            issues.push(CalibrationIssue::LowSignal);
        }
        if s.correlation.abs() > 0.9 {
            issues.push(CalibrationIssue::Mono);
        }
    }

    let mut decoder = Decoder::new(format, sample_rate);
    decoder.noise_threshold = noise_threshold;
    decoder.swap_channels = swap_channels;
    let block = ((sample_rate / 100.0) as usize).max(1) * 2;
    let mut speed = 0.0;
    for chunk in frames.chunks(block) {
        speed = decoder.process(chunk).speed;
    }
    let mut measured_speed = None;
    if issues.iter().all(|i| !i.is_critical()) {
        measured_speed = Some(speed);
        if (speed + 1.0).abs() < 0.1 {
            issues.push(CalibrationIssue::LeftRightFlipped);
        } else if (speed - 1.0).abs() > 0.1 {
            issues.push(CalibrationIssue::InvalidSignal);
        }
    }
    CalibrationReport {
        issues,
        noise_threshold: None,
        measured_speed,
        level: level as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::super::format::FORMATS;
    use super::super::signal::TimecodeGenerator;
    use super::*;

    const RATE: f64 = 44_100.0;

    fn playing(level: f64, swapped: bool) -> Vec<f32> {
        let mut g = TimecodeGenerator::new(&FORMATS[0], RATE, 20.0);
        g.level = level;
        g.swapped = swapped;
        g.take(STEP_SECONDS, 1.0)
    }

    #[test]
    fn good_setup_passes() {
        let r = calibrate_playing(&playing(0.4, false), RATE, &FORMATS[0], 0.01, false);
        assert_eq!(r.issues, vec![]);
        assert!((r.measured_speed.unwrap() - 1.0).abs() < 0.01);
    }

    #[test]
    fn detects_flipped_cables() {
        let r = calibrate_playing(&playing(0.4, true), RATE, &FORMATS[0], 0.01, false);
        assert_eq!(r.issues, vec![CalibrationIssue::LeftRightFlipped]);
    }

    #[test]
    fn swap_channels_setting_corrects_flipped_cables() {
        let r = calibrate_playing(&playing(0.4, true), RATE, &FORMATS[0], 0.01, true);
        assert_eq!(r.issues, vec![]);
        assert!((r.measured_speed.unwrap() - 1.0).abs() < 0.01);
    }

    #[test]
    fn detects_missing_channels_and_mono() {
        let both = playing(0.4, false);
        let left_only: Vec<f32> = both.chunks(2).flat_map(|f| [f[0], 0.0]).collect();
        assert_eq!(
            calibrate_playing(&left_only, RATE, &FORMATS[0], 0.01, false).issues,
            vec![CalibrationIssue::NoSignalRight]
        );
        let mono: Vec<f32> = both.chunks(2).flat_map(|f| [f[0], f[0]]).collect();
        assert!(calibrate_playing(&mono, RATE, &FORMATS[0], 0.01, false).issues.contains(&CalibrationIssue::Mono));
        assert_eq!(
            calibrate_playing(&vec![0.0; 2000], RATE, &FORMATS[0], 0.01, false).issues,
            vec![CalibrationIssue::NoSignal]
        );
    }

    #[test]
    fn detects_level_problems() {
        assert!(calibrate_playing(&playing(1.2, false), RATE, &FORMATS[0], 0.01, false)
            .issues
            .contains(&CalibrationIssue::Clipping));
        assert!(calibrate_playing(&playing(0.8, false), RATE, &FORMATS[0], 0.01, false)
            .issues
            .contains(&CalibrationIssue::InsufficientHeadroom));
        assert!(calibrate_playing(&playing(0.02, false), RATE, &FORMATS[0], 0.005, false)
            .issues
            .contains(&CalibrationIssue::LowSignal));
    }

    #[test]
    fn wrong_speed_is_invalid_signal() {
        let mut g = TimecodeGenerator::new(&FORMATS[0], RATE, 20.0);
        g.level = 0.4;
        // A 45 RPM turntable playing a 33⅓ record.
        let r = calibrate_playing(&g.take(STEP_SECONDS, 1.35), RATE, &FORMATS[0], 0.01, false);
        assert_eq!(r.issues, vec![CalibrationIssue::InvalidSignal]);
    }

    #[test]
    fn stopped_step_sets_threshold_and_flags_noise() {
        let quiet: Vec<f32> = (0..88_200).map(|i| ((i * 7919 % 101) as f32 / 101.0 - 0.5) * 0.004).collect();
        let r = calibrate_stopped(&quiet, RATE);
        assert!(r.issues.is_empty());
        assert!(r.noise_threshold.unwrap() >= 0.002);
        let hum: Vec<f32> = (0..88_200)
            .flat_map(|i| {
                let x = (std::f64::consts::TAU * 50.0 * i as f64 / RATE).sin() as f32 * 0.1;
                [x, x]
            })
            .collect();
        let r = calibrate_stopped(&hum, RATE);
        assert!(r.issues.contains(&CalibrationIssue::ExcessiveNoise));
        assert!(r.issues.contains(&CalibrationIssue::LowFrequencyInterference));
    }
}
