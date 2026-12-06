//! Timecode formats: the carrier frequency, and for absolute formats the linear
//! feedback shift register (LFSR) that numbers each carrier cycle.
//!
//! A timecode record is a stereo sine carrier, with the right channel a quarter turn
//! ahead of the left. The direction and speed of that rotation give relative motion.
//! Absolute formats also vary the amplitude of each cycle to spell out one bit of an
//! LFSR sequence, so any run of `bits` consecutive cycles names a unique position.

use std::sync::OnceLock;

/// A timecode format.
#[derive(Debug)]
pub struct TimecodeFormat {
    /// Stable identifier, used in saved settings.
    pub id: &'static str,
    /// Name shown to the user.
    pub name: &'static str,
    /// Carrier cycles per second at the reference speed (33⅓ RPM for 12" records).
    pub carrier_hz: f64,
    /// The LFSR that numbers cycles, for formats that support absolute mode.
    pub lfsr: Option<Lfsr>,
    /// Cycles of timecode on the record (the playable length is this over the carrier).
    pub length_cycles: u32,
    /// Cycles at the start of the record that are lead-in before the usable area.
    pub safe_cycles: u32,
    lookup: OnceLock<Vec<(u32, u32)>>,
}

/// A Fibonacci LFSR. New bits enter at the most significant end; bit zero is always
/// a tap, so the register can also be run backwards.
#[derive(Debug, Clone, Copy)]
pub struct Lfsr {
    pub bits: u32,
    pub seed: u32,
    pub taps: u32,
}

fn parity(x: u32) -> u32 {
    x.count_ones() & 1
}

impl Lfsr {
    fn mask(&self) -> u32 {
        if self.bits == 32 {
            u32::MAX
        } else {
            (1 << self.bits) - 1
        }
    }

    /// The register after one more cycle.
    pub fn next(&self, state: u32) -> u32 {
        let bit = parity(state & (self.taps | 1));
        (state >> 1) | (bit << (self.bits - 1))
    }

    /// The register one cycle earlier: the inverse of [`Lfsr::next`].
    pub fn prev(&self, state: u32) -> u32 {
        let top = state >> (self.bits - 1);
        let shifted = (state << 1) & self.mask();
        // next() made `top` from the parity of the old state's tapped bits; bit zero
        // is always tapped, so it is whatever makes that parity come out right.
        let bit0 = top ^ parity(shifted & (self.taps | 1));
        shifted | bit0
    }

    /// The bit a cycle carries: the newest bit of the register at that cycle.
    pub fn output(&self, state: u32) -> bool {
        state >> (self.bits - 1) & 1 == 1
    }
}

impl TimecodeFormat {
    /// Whether the format can report where the needle is.
    pub fn supports_absolute(&self) -> bool {
        self.lfsr.is_some()
    }

    /// The register value at cycle `n`.
    pub fn state_at(&self, n: u32) -> Option<u32> {
        let lfsr = self.lfsr?;
        let mut s = lfsr.seed;
        for _ in 0..n {
            s = lfsr.next(s);
        }
        Some(s)
    }

    /// Which cycle a register value belongs to, if it occurs on the record.
    pub fn cycle_of(&self, state: u32) -> Option<u32> {
        let table = self.lookup.get_or_init(|| self.build_lookup());
        table.binary_search_by_key(&state, |&(s, _)| s).ok().map(|i| table[i].1)
    }

    /// Build the state-to-cycle table ahead of time, so the audio thread never does.
    pub fn prepare(&self) {
        let _ = self.lookup.get_or_init(|| self.build_lookup());
    }

    fn build_lookup(&self) -> Vec<(u32, u32)> {
        let Some(lfsr) = self.lfsr else { return Vec::new() };
        let mut table = Vec::with_capacity(self.length_cycles as usize);
        let mut s = lfsr.seed;
        for n in 0..self.length_cycles {
            table.push((s, n));
            s = lfsr.next(s);
        }
        table.sort_unstable();
        table
    }

    /// Seconds of usable timecode.
    pub fn length_seconds(&self) -> f64 {
        f64::from(self.length_cycles) / self.carrier_hz
    }

    /// Look a format up by its identifier.
    pub fn by_id(id: &str) -> Option<&'static TimecodeFormat> {
        FORMATS.iter().find(|f| f.id == id)
    }
}

/// The formats Beat Link Trigger knows.
///
/// Absolute decoding follows the published description of Serato's CV02 record (a
/// 1 kHz carrier, numbered by a 20-bit LFSR). It has been checked against signals
/// this module synthesizes, not yet against a real pressing, so it is marked
/// experimental in the interface. Relative mode only needs the carrier frequency and
/// works with any quadrature timecode.
pub static FORMATS: [TimecodeFormat; 4] = [
    TimecodeFormat {
        id: "serato-cv02",
        name: "Serato CV02 (12\")",
        carrier_hz: 1000.0,
        lfsr: Some(Lfsr {
            bits: 20,
            seed: 0x59017,
            taps: 0x361e4,
        }),
        length_cycles: 712_000,
        safe_cycles: 625_000,
        lookup: OnceLock::new(),
    },
    TimecodeFormat {
        id: "serato-cv02-relative",
        name: "Serato CV02 (relative only)",
        carrier_hz: 1000.0,
        lfsr: None,
        length_cycles: 712_000,
        safe_cycles: 625_000,
        lookup: OnceLock::new(),
    },
    TimecodeFormat {
        id: "traktor-mk2",
        name: "Traktor Scratch MK2 (relative only)",
        carrier_hz: 2500.0,
        lfsr: None,
        length_cycles: 1_800_000,
        safe_cycles: 1_725_000,
        lookup: OnceLock::new(),
    },
    TimecodeFormat {
        id: "mixvibes",
        name: "MixVibes DVS (relative only)",
        carrier_hz: 1300.0,
        lfsr: None,
        length_cycles: 1_000_000,
        safe_cycles: 950_000,
        lookup: OnceLock::new(),
    },
];

/// The format used when none is configured.
pub fn default_format() -> &'static TimecodeFormat {
    &FORMATS[0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prev_undoes_next() {
        let lfsr = FORMATS[0].lfsr.unwrap();
        let mut s = lfsr.seed;
        for _ in 0..10_000 {
            let n = lfsr.next(s);
            assert_eq!(lfsr.prev(n), s);
            s = n;
        }
    }

    #[test]
    fn serato_sequence_has_no_repeats_on_the_record() {
        let f = &FORMATS[0];
        f.prepare();
        let table = f.lookup.get().unwrap();
        assert_eq!(table.len(), f.length_cycles as usize);
        assert!(
            table.windows(2).all(|w| w[0].0 != w[1].0),
            "a register value repeats, so positions would be ambiguous"
        );
    }

    #[test]
    fn lookup_finds_cycles() {
        let f = &FORMATS[0];
        for n in [0, 1, 12_345, 600_000, f.length_cycles - 1] {
            assert_eq!(f.cycle_of(f.state_at(n).unwrap()), Some(n));
        }
    }

    #[test]
    fn ids_are_unique() {
        for (i, a) in FORMATS.iter().enumerate() {
            assert!(FORMATS.iter().skip(i + 1).all(|b| b.id != a.id));
            assert_eq!(TimecodeFormat::by_id(a.id).map(|f| f.id), Some(a.id));
        }
    }
}
