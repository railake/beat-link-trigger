//! Synthesized timecode, for tests and for checking a setup without a turntable.

use std::f64::consts::TAU;

use super::format::TimecodeFormat;

/// Amplitude of a cycle carrying a zero bit, relative to a one bit.
pub const ZERO_BIT_LEVEL: f64 = 0.6;

/// Generates the stereo signal a turntable would produce playing a timecode record.
pub struct TimecodeGenerator {
    format: &'static TimecodeFormat,
    sample_rate: f64,
    /// Position on the record, in carrier cycles.
    position: f64,
    /// The cycle whose register value `state` holds.
    cycle: i64,
    state: u32,
    /// Peak level of a one bit.
    pub level: f64,
    /// Swap the channels, as reversed RCA plugs would.
    pub swapped: bool,
}

impl TimecodeGenerator {
    /// Start at `seconds` into the record.
    pub fn new(format: &'static TimecodeFormat, sample_rate: f64, seconds: f64) -> Self {
        let position = seconds * format.carrier_hz;
        let cycle = position.floor() as i64;
        let state = format.state_at(cycle.max(0) as u32).unwrap_or(0);
        TimecodeGenerator {
            format,
            sample_rate,
            position,
            cycle,
            state,
            level: 0.5,
            swapped: false,
        }
    }

    /// Where the needle is, in seconds.
    pub fn seconds(&self) -> f64 {
        self.position / self.format.carrier_hz
    }

    fn amplitude(&mut self) -> f64 {
        let Some(lfsr) = self.format.lfsr else { return self.level };
        let target = self.position.floor() as i64;
        while self.cycle < target {
            self.state = lfsr.next(self.state);
            self.cycle += 1;
        }
        while self.cycle > target {
            self.state = lfsr.prev(self.state);
            self.cycle -= 1;
        }
        if lfsr.output(self.state) {
            self.level
        } else {
            self.level * ZERO_BIT_LEVEL
        }
    }

    /// Append `frames` interleaved stereo frames at `speed` (1.0 is the reference speed,
    /// negative plays backwards).
    pub fn generate(&mut self, frames: usize, speed: f64, out: &mut Vec<f32>) {
        let step = speed * self.format.carrier_hz / self.sample_rate;
        for _ in 0..frames {
            let a = self.amplitude();
            let angle = TAU * self.position.rem_euclid(1.0);
            let (l, r) = ((a * angle.cos()) as f32, (a * angle.sin()) as f32);
            if self.swapped {
                out.extend_from_slice(&[r, l]);
            } else {
                out.extend_from_slice(&[l, r]);
            }
            self.position += step;
        }
    }

    /// Convenience: a fresh buffer of `seconds` of signal.
    pub fn take(&mut self, seconds: f64, speed: f64) -> Vec<f32> {
        let frames = (seconds * self.sample_rate).round() as usize;
        let mut out = Vec::with_capacity(frames * 2);
        self.generate(frames, speed, &mut out);
        out
    }
}
