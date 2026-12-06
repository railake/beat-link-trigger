//! Decodes timecode audio into speed, direction and (for absolute formats) position.
//!
//! The left and right channels form a rotating vector. Its angle advances one turn
//! per carrier cycle, so the rate of turning gives speed and its sign gives
//! direction. For absolute formats each cycle's amplitude is one bit of an LFSR
//! sequence; once enough bits have been read in a row, the register value is looked
//! up to find which cycle of the record the needle is in.

use std::f64::consts::TAU;

use serde::{Deserialize, Serialize};

use super::format::TimecodeFormat;

/// How quickly speed readings follow the record, traded against noise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Sensitivity {
    /// Better resilience against noise.
    Stable,
    #[default]
    Recommended,
    /// Better for very slow scratching.
    Sensitive,
}

impl Sensitivity {
    pub const ALL: [Sensitivity; 3] = [Sensitivity::Stable, Sensitivity::Recommended, Sensitivity::Sensitive];

    /// Time constant of the speed filter, in seconds.
    fn time_constant(self) -> f64 {
        match self {
            Sensitivity::Stable => 0.060,
            Sensitivity::Recommended => 0.025,
            Sensitivity::Sensitive => 0.008,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Sensitivity::Stable => "More stable",
            Sensitivity::Recommended => "Recommended",
            Sensitivity::Sensitive => "More sensitive",
        }
    }
}

/// What one block of audio said about the record.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Reading {
    /// Speed relative to the reference (1.0 is the record's nominal speed at ±0%;
    /// negative is backwards).
    pub speed: f64,
    /// Whether the signal is above the noise threshold.
    pub signal: bool,
    /// Mean vector length over the block (0 to about 1).
    pub level: f32,
    /// Seconds into the record, once the decoder knows where the needle is.
    pub position: Option<f64>,
    /// Whether `position` was confirmed by bits read recently, rather than carried
    /// forward from an earlier lock.
    pub locked: bool,
    /// Seconds of audio this reading covers.
    pub duration: f64,
}

/// A timecode decoder for one deck.
pub struct Decoder {
    format: &'static TimecodeFormat,
    sample_rate: f64,
    sensitivity: Sensitivity,
    /// Signal below this vector length is treated as silence.
    pub noise_threshold: f32,
    /// Swap left and right before decoding.
    pub swap_channels: bool,
    dc: [DcBlocker; 2],
    /// Unwrapped angle, in turns (carrier cycles), since the decoder started.
    phase: f64,
    last_angle: Option<f64>,
    speed: f64,
    bits: BitReader,
}

#[derive(Default, Clone, Copy)]
struct DcBlocker {
    x: f64,
    y: f64,
}

impl DcBlocker {
    fn step(&mut self, x: f64) -> f64 {
        let y = x - self.x + 0.999 * self.y;
        self.x = x;
        self.y = y;
        y
    }
}

/// Reads one bit per carrier cycle and tracks the LFSR register.
#[derive(Default)]
struct BitReader {
    /// The relative cycle the decoder is in (floor of `phase`).
    cycle: i64,
    mag_sum: f64,
    mag_count: u32,
    /// Running mean of cycle magnitudes, the threshold between zero and one bits.
    reference: Option<f64>,
    /// Register value of `window_cycle`.
    window: u32,
    window_cycle: Option<i64>,
    /// Bits in a row that agree with the sequence.
    valid: u32,
    /// Absolute cycle minus relative cycle, once known.
    offset: Option<i64>,
    /// Whether the offset was confirmed by the most recent bits.
    locked: bool,
    /// Cycles read so far, to settle the bit threshold quickly at first.
    seen: u32,
    /// While locked: bits in a row that disagreed with the predicted sequence.
    mismatches: u32,
    /// While finding the position: an offset and how many cycles in a row agreed.
    candidate: Option<(i64, u32)>,
}

/// Cycles in a row that must agree on the position before it is trusted.
const CONFIRM_CYCLES: u32 = 8;
/// Wrong bits in a row, once locked, before the position is abandoned (a needle drop
/// or a damaged groove). Single misread bits are tolerated.
const MAX_MISMATCHES: u32 = 4;

impl BitReader {
    fn reset(&mut self) {
        *self = BitReader {
            cycle: self.cycle,
            offset: self.offset,
            ..BitReader::default()
        };
    }

    /// A cycle has been left. `completed` is its relative index, `forward` the
    /// direction of travel.
    fn complete(&mut self, format: &TimecodeFormat, completed: i64, forward: bool) {
        let Some(lfsr) = format.lfsr else { return };
        if self.mag_count < 4 {
            // The needle only touched this cycle (it turned round at the edge) or
            // moved too fast to read it. Skip the bit, but keep the register: the
            // next full cycle can still be checked against it.
            return;
        }
        let mag = self.mag_sum / f64::from(self.mag_count);
        let reference = *self.reference.get_or_insert(mag);
        let bit = mag > reference;
        self.seen = self.seen.saturating_add(1);
        let rate = if self.seen < 32 { 0.25 } else { 0.02 };
        self.reference = Some(reference + rate * (mag - reference));

        match self.window_cycle {
            Some(w) if w == completed - 1 => {
                if self.locked {
                    // Known position: the next register value is predictable, so
                    // check the bit against it rather than trusting what was read.
                    self.window = lfsr.next(self.window);
                    self.check(lfsr.output(self.window) == bit);
                } else {
                    self.window = (self.window >> 1) | (u32::from(bit) << (lfsr.bits - 1));
                    self.valid = (self.valid + 1).min(lfsr.bits);
                }
            }
            Some(w) if w == completed => {
                // Back through the cycle the register already describes: no new bit.
            }
            Some(w) if w == completed + 1 && self.valid >= lfsr.bits => {
                self.window = lfsr.prev(self.window);
                let agrees = lfsr.output(self.window) == bit;
                if self.locked {
                    self.check(agrees);
                } else if !agrees {
                    self.valid = 0;
                    self.candidate = None;
                }
            }
            _ => {
                self.window = u32::from(bit) << (lfsr.bits - 1);
                self.valid = 1;
                self.locked = false;
                self.candidate = None;
            }
        }
        self.window_cycle = Some(completed);

        if !self.locked && forward && self.valid >= lfsr.bits {
            match format.cycle_of(self.window) {
                Some(absolute) => {
                    let offset = i64::from(absolute) - completed;
                    let agreed = match self.candidate {
                        Some((o, n)) if o == offset => n + 1,
                        _ => 1,
                    };
                    self.candidate = Some((offset, agreed));
                    if agreed >= CONFIRM_CYCLES {
                        self.offset = Some(offset);
                        self.locked = true;
                        self.mismatches = 0;
                        self.candidate = None;
                    }
                }
                None => {
                    self.valid = 0;
                    self.candidate = None;
                }
            }
        }
    }

    fn check(&mut self, agrees: bool) {
        if agrees {
            self.mismatches = 0;
            return;
        }
        self.mismatches += 1;
        if self.mismatches >= MAX_MISMATCHES {
            self.locked = false;
            self.valid = 0;
            self.candidate = None;
        }
    }
}

impl Decoder {
    pub fn new(format: &'static TimecodeFormat, sample_rate: f64) -> Self {
        format.prepare();
        Decoder {
            format,
            sample_rate,
            sensitivity: Sensitivity::default(),
            noise_threshold: 0.01,
            swap_channels: false,
            dc: [DcBlocker::default(); 2],
            phase: 0.0,
            last_angle: None,
            speed: 0.0,
            bits: BitReader::default(),
        }
    }

    pub fn format(&self) -> &'static TimecodeFormat {
        self.format
    }

    pub fn set_sensitivity(&mut self, s: Sensitivity) {
        self.sensitivity = s;
    }

    /// Forget the absolute position, e.g. after the record is changed.
    pub fn forget_position(&mut self) {
        self.bits.reset();
        self.bits.offset = None;
    }

    /// Decode a block of interleaved stereo samples.
    pub fn process(&mut self, frames: &[f32]) -> Reading {
        let n = frames.len() / 2;
        if n == 0 || self.sample_rate <= 0.0 || !self.sample_rate.is_finite() {
            return Reading {
                speed: self.speed,
                ..Reading::default()
            };
        }
        let duration = n as f64 / self.sample_rate;
        let threshold = f64::from(self.noise_threshold);
        let mut turns = 0.0;
        let mut level_sum = 0.0;
        let mut moved = false;

        for frame in frames.chunks_exact(2) {
            let (mut l, mut r) = (f64::from(frame[0]), f64::from(frame[1]));
            if self.swap_channels {
                std::mem::swap(&mut l, &mut r);
            }
            let (l, r) = (self.dc[0].step(l), self.dc[1].step(r));
            let mag = l.hypot(r);
            level_sum += mag;
            if mag < threshold {
                // Silence or noise: the angle means nothing, so don't follow it.
                self.last_angle = None;
                continue;
            }
            let angle = r.atan2(l) / TAU;
            let delta = match self.last_angle {
                Some(last) => {
                    let d = angle - last;
                    d - d.round()
                }
                None => {
                    // Re-anchor so cycle boundaries fall where the angle is zero. The
                    // partial cycle read before the gap can't give a reliable bit.
                    self.phase = self.phase.floor() + angle.rem_euclid(1.0);
                    self.bits.mag_sum = 0.0;
                    self.bits.mag_count = 0;
                    0.0
                }
            };
            self.last_angle = Some(angle);
            self.phase += delta;
            turns += delta;
            moved = true;

            let cycle = self.phase.floor() as i64;
            if cycle != self.bits.cycle {
                let forward = cycle > self.bits.cycle;
                let completed = self.bits.cycle;
                if (cycle - completed).abs() == 1 {
                    self.bits.complete(self.format, completed, forward);
                } else {
                    self.bits.reset();
                }
                self.bits.cycle = cycle;
                self.bits.mag_sum = 0.0;
                self.bits.mag_count = 0;
            }
            self.bits.mag_sum += mag;
            self.bits.mag_count += 1;
        }

        let level = level_sum / n as f64;
        let signal = level >= threshold && moved;
        let raw = if signal { turns / duration / self.format.carrier_hz } else { 0.0 };
        let alpha = 1.0 - (-duration / self.sensitivity.time_constant()).exp();
        self.speed += alpha * (raw - self.speed);
        if !signal && self.speed.abs() < 0.001 {
            self.speed = 0.0;
        }

        let position = self.bits.offset.map(|o| (self.phase + o as f64) / self.format.carrier_hz);
        Reading {
            speed: self.speed,
            signal,
            level: level as f32,
            position,
            locked: self.bits.locked,
            duration,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::format::{TimecodeFormat, FORMATS};
    use super::super::signal::TimecodeGenerator;
    use super::*;

    const RATE: f64 = 48_000.0;

    fn settle(d: &mut Decoder, g: &mut TimecodeGenerator, seconds: f64, speed: f64) -> Reading {
        let mut last = Reading::default();
        for _ in 0..(seconds / 0.01) as usize {
            last = d.process(&g.take(0.01, speed));
        }
        last
    }

    #[test]
    fn measures_speed_and_direction() {
        let format = TimecodeFormat::by_id("serato-cv02-relative").unwrap();
        for speed in [1.0, 1.08, 0.5, -1.0, -0.25, 2.0] {
            let mut d = Decoder::new(format, RATE);
            let mut g = TimecodeGenerator::new(format, RATE, 60.0);
            let r = settle(&mut d, &mut g, 0.5, speed);
            assert!(r.signal);
            assert!((r.speed - speed).abs() < 0.01, "expected {speed}, got {}", r.speed);
        }
    }

    #[test]
    fn swapped_channels_read_backwards_unless_corrected() {
        let format = &FORMATS[0];
        let mut d = Decoder::new(format, RATE);
        let mut g = TimecodeGenerator::new(format, RATE, 30.0);
        g.swapped = true;
        assert!(settle(&mut d, &mut g, 0.3, 1.0).speed < -0.9);
        d.swap_channels = true;
        assert!(settle(&mut d, &mut g, 0.3, 1.0).speed > 0.9);
    }

    #[test]
    fn silence_reads_as_stopped() {
        let mut d = Decoder::new(&FORMATS[0], RATE);
        let noise: Vec<f32> = (0..960).map(|i| ((i * 7919 % 13) as f32 - 6.0) * 0.0002).collect();
        let r = d.process(&noise);
        assert!(!r.signal);
        assert_eq!(r.speed, 0.0);
    }

    #[test]
    fn finds_absolute_position() {
        let format = &FORMATS[0];
        let mut d = Decoder::new(format, RATE);
        let mut g = TimecodeGenerator::new(format, RATE, 123.4);
        let r = settle(&mut d, &mut g, 0.2, 1.0);
        assert!(r.locked, "no lock after 200 cycles");
        let pos = r.position.unwrap();
        assert!((pos - g.seconds()).abs() < 0.005, "decoded {pos}, needle at {}", g.seconds());
    }

    #[test]
    fn follows_needle_drops_and_reverse_play() {
        let format = &FORMATS[0];
        let mut d = Decoder::new(format, RATE);
        let mut g = TimecodeGenerator::new(format, RATE, 10.0);
        settle(&mut d, &mut g, 0.2, 1.0);
        // Play backwards: the lock should hold and the position should go down.
        let r = settle(&mut d, &mut g, 0.5, -1.0);
        assert!(r.locked);
        assert!((r.position.unwrap() - g.seconds()).abs() < 0.01);
        // Needle drop to a new spot.
        let mut dropped = TimecodeGenerator::new(format, RATE, 300.0);
        let r = settle(&mut d, &mut dropped, 0.2, 1.0);
        assert!(r.locked);
        assert!((r.position.unwrap() - dropped.seconds()).abs() < 0.01);
    }

    #[test]
    fn lock_survives_scratching() {
        let format = &FORMATS[0];
        let mut d = Decoder::new(format, RATE);
        let mut g = TimecodeGenerator::new(format, RATE, 50.0);
        settle(&mut d, &mut g, 0.2, 1.0);
        // Baby scratches: back and forth with turnarounds at varying points.
        for (i, speed) in [-0.7, 0.9, -1.3, 0.4, -0.2, 1.6, -0.9, 1.0].iter().enumerate() {
            let r = settle(&mut d, &mut g, 0.03 + 0.007 * i as f64, *speed);
            assert!(r.signal);
        }
        let r = settle(&mut d, &mut g, 0.05, 1.0);
        assert!(r.locked, "lost the position while scratching");
        assert!(
            (r.position.unwrap() - g.seconds()).abs() < 0.01,
            "decoded {:?}, needle at {}",
            r.position,
            g.seconds()
        );
    }

    #[test]
    fn one_misread_bit_does_not_move_the_position() {
        let format = &FORMATS[0];
        let mut d = Decoder::new(format, RATE);
        let mut g = TimecodeGenerator::new(format, RATE, 77.0);
        settle(&mut d, &mut g, 0.2, 1.0);
        // Damage one cycle (48 samples at 1 kHz) in the middle of a block.
        let mut block = g.take(0.01, 1.0);
        for x in &mut block[2 * 200..2 * 248] {
            *x *= 1.9;
        }
        d.process(&block);
        let r = settle(&mut d, &mut g, 0.05, 1.0);
        assert!(r.locked);
        assert!((r.position.unwrap() - g.seconds()).abs() < 0.005);
    }

    #[test]
    fn random_amplitudes_never_lock() {
        let format = &FORMATS[0];
        let mut d = Decoder::new(format, RATE);
        let mut seed = 0x1234_5678u32;
        let mut phase = 0.0f64;
        let mut amp = 0.5;
        for _ in 0..100 {
            let mut block = Vec::with_capacity(960);
            for _ in 0..480 {
                let before = phase.floor();
                phase += 1000.0 / RATE;
                if phase.floor() != before {
                    seed ^= seed << 13;
                    seed ^= seed >> 17;
                    seed ^= seed << 5;
                    amp = if seed & 1 == 1 { 0.5 } else { 0.3 };
                }
                let a = TAU * phase.fract();
                block.extend_from_slice(&[(amp * a.cos()) as f32, (amp * a.sin()) as f32]);
            }
            let r = d.process(&block);
            assert!(!r.locked, "locked onto a sequence that isn't on any record");
        }
    }

    #[test]
    fn zero_sample_rate_is_harmless() {
        let mut d = Decoder::new(&FORMATS[0], 0.0);
        let r = d.process(&[0.5, 0.0, 0.0, 0.5]);
        assert!(r.speed.is_finite() && r.position.is_none());
    }

    #[test]
    fn relative_formats_never_report_position() {
        let format = TimecodeFormat::by_id("mixvibes").unwrap();
        let mut d = Decoder::new(format, RATE);
        let mut g = TimecodeGenerator::new(format, RATE, 5.0);
        let r = settle(&mut d, &mut g, 0.3, 1.0);
        assert!(r.position.is_none() && !r.locked);
    }
}
