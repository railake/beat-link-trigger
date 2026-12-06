//! Pioneer CDJ HID control reports (types `0x20` in, `0x21` out).
//!
//! Layout from [swiftb0y's CDJ HID analysis](https://swiftb0y.github.io/CDJHidProtocol/hid-analysis/control.html).
//! The needle pad reports a 0–599 position; Beat Link Trigger maps that onto the
//! loaded track so a touch seeks the software playhead (and the host echoes time
//! back so the CDJ's elapsed display follows).

/// Needle search reports this many steps from start to end of the track.
pub const NEEDLE_STEPS: u16 = 599;

/// Bytes in a control input (`0x20`) or output (`0x21`) report, including the
/// leading deck nibble / type byte pair used on the wire.
pub const CONTROL_REPORT_LEN: usize = 0x28;

/// What the CDJ last reported about its controls.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputReport {
    pub play_pause: bool,
    pub cue: bool,
    pub search_forward: bool,
    pub search_backward: bool,
    pub needle_touched: bool,
    /// 0 = start of track, [`NEEDLE_STEPS`] = end.
    pub needle: u16,
    pub tempo_slider: u16,
    pub jog_position: u16,
    pub jog_speed: u16,
    pub platter_touch: bool,
    pub sync: bool,
    pub master: bool,
}

impl InputReport {
    /// Parse a CDJ→host control packet. Accepts either a bare payload starting at
    /// type `0x20`, or a packet that still has the leading deck byte (`0x00`).
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let body = strip_deck_prefix(bytes, 0x20)?;
        if body.len() < 0x1D {
            return None;
        }
        Some(InputReport {
            play_pause: body[0x02] & (1 << 7) != 0,
            cue: body[0x02] & (1 << 6) != 0,
            search_forward: body[0x02] & (1 << 5) != 0,
            search_backward: body[0x02] & (1 << 4) != 0,
            platter_touch: body[0x04] & (1 << 4) != 0,
            needle_touched: body[0x04] & (1 << 0) != 0,
            master: body[0x05] & (1 << 5) != 0,
            sync: body[0x05] & (1 << 4) != 0,
            tempo_slider: u16::from_le_bytes([body[0x15], body[0x16]]),
            jog_position: u16::from_le_bytes([body[0x17], body[0x18]]),
            jog_speed: u16::from_le_bytes([body[0x19], body[0x1A]]),
            needle: u16::from_le_bytes([body[0x1B], body[0x1C]]).min(NEEDLE_STEPS),
        })
    }
}

/// Map a needle pad reading onto a track position in milliseconds.
pub fn needle_to_ms(needle: u16, length_ms: i64) -> i64 {
    if length_ms <= 0 {
        return 0;
    }
    let n = u64::from(needle.min(NEEDLE_STEPS));
    ((n * length_ms as u64) / u64::from(NEEDLE_STEPS)) as i64
}

/// Map a track position onto the needle pad's 0–599 scale (for tests and UI).
pub fn ms_to_needle(position_ms: i64, length_ms: i64) -> u16 {
    if length_ms <= 0 {
        return 0;
    }
    let p = position_ms.clamp(0, length_ms) as u64;
    ((p * u64::from(NEEDLE_STEPS)) / length_ms as u64).min(u64::from(NEEDLE_STEPS)) as u16
}

/// Host→CDJ status the CDJ draws on its LEDs and time displays.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputReport {
    pub playing: bool,
    pub cued: bool,
    pub sync: bool,
    pub master: bool,
    pub slip: bool,
    pub reverse: bool,
    pub vinyl_mode: bool,
    pub elapsed_ms: u32,
    pub length_ms: u32,
    pub bpm: f64,
    /// Pitch delta in percent (0 = track tempo).
    pub pitch_percent: f64,
}

impl Default for OutputReport {
    fn default() -> Self {
        OutputReport {
            playing: false,
            cued: true,
            sync: false,
            master: false,
            slip: false,
            reverse: false,
            vinyl_mode: true,
            elapsed_ms: 0,
            length_ms: 0,
            bpm: 120.0,
            pitch_percent: 0.0,
        }
    }
}

impl OutputReport {
    /// Build a host→CDJ control packet (type `0x21`), with a leading deck byte of 0.
    pub fn encode(&self) -> [u8; CONTROL_REPORT_LEN] {
        let mut out = [0u8; CONTROL_REPORT_LEN];
        out[0x00] = 0x00;
        out[0x01] = 0x21;
        if self.playing {
            out[0x02] |= 1 << 7;
        }
        if self.cued {
            out[0x02] |= 1 << 6;
        }
        // Cursor red.
        out[0x02] |= 0b10;
        // Tempo range ±10%.
        out[0x04] = 0b0010 << 4;
        if self.vinyl_mode {
            // Vinyl mode LED.
            out[0x05] |= 0b01;
        }
        if self.master {
            out[0x05] |= 1 << 7;
        }
        if self.sync {
            out[0x05] |= 1 << 6;
        }
        if self.slip {
            out[0x05] |= 1 << 3;
        }
        if self.reverse {
            out[0x05] |= 1 << 2;
        }
        // Quantize 1 beat, grey.
        out[0x06] = 0b001 << 5;
        // Jog display + BPM visible.
        out[0x09] = (1 << 7) | (1 << 5);
        write_time(&mut out[0x0B..0x0F], self.elapsed_ms);
        write_time(&mut out[0x0F..0x13], self.length_ms);
        let whole = self.bpm.floor().clamp(0.0, 255.0) as u8;
        let frac = ((self.bpm.fract() * 10.0).round() as u8).min(9);
        out[0x15] = whole;
        out[0x16] = frac << 4;
        let delta = (self.pitch_percent * 100.0)
            .round()
            .clamp(-32_767.0, 32_767.0) as i16;
        let d = delta as u16;
        out[0x17] = (d & 0xFF) as u8;
        out[0x18] = (d >> 8) as u8;
        out
    }
}

fn strip_deck_prefix(bytes: &[u8], expected_type: u8) -> Option<&[u8]> {
    if bytes.len() >= 2 && bytes[1] == expected_type {
        Some(bytes)
    } else if !bytes.is_empty() && bytes[0] == expected_type {
        // Some stacks omit the deck byte and start at the type.
        None
    } else {
        None
    }
}

fn write_time(dest: &mut [u8], ms: u32) {
    let total_ms = ms;
    let minutes = (total_ms / 60_000) as u8;
    let seconds = ((total_ms / 1000) % 60) as u8;
    let millis = (total_ms % 1000) as u16;
    dest[0] = minutes;
    dest[1] = seconds;
    dest[2] = (millis & 0xFF) as u8;
    dest[3] = (millis >> 8) as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needle_maps_ends_and_middle() {
        assert_eq!(needle_to_ms(0, 60_000), 0);
        assert_eq!(needle_to_ms(NEEDLE_STEPS, 60_000), 60_000);
        let mid = needle_to_ms(NEEDLE_STEPS / 2, 60_000);
        assert!((mid - 30_000).abs() < 100);
        assert_eq!(ms_to_needle(0, 60_000), 0);
        assert_eq!(ms_to_needle(60_000, 60_000), NEEDLE_STEPS);
    }

    #[test]
    fn parses_needle_from_input_report() {
        let mut bytes = [0u8; CONTROL_REPORT_LEN];
        bytes[0] = 0x00;
        bytes[1] = 0x20;
        bytes[0x04] = 1 << 0; // needle touched
        bytes[0x1B] = 100;
        bytes[0x1C] = 0;
        let report = InputReport::parse(&bytes).unwrap();
        assert!(report.needle_touched);
        assert_eq!(report.needle, 100);
        assert_eq!(
            needle_to_ms(report.needle, 429_000),
            needle_to_ms(100, 429_000)
        );
    }

    #[test]
    fn encodes_elapsed_time_struct() {
        let report = OutputReport {
            elapsed_ms: 65_432, // 1:05.432
            length_ms: 429_000,
            playing: true,
            bpm: 128.5,
            pitch_percent: -3.25,
            ..OutputReport::default()
        };
        let bytes = report.encode();
        assert_eq!(bytes[1], 0x21);
        assert_eq!(bytes[0x0B], 1); // minutes
        assert_eq!(bytes[0x0C], 5); // seconds
        assert_eq!(u16::from_le_bytes([bytes[0x0D], bytes[0x0E]]), 432);
        assert_eq!(bytes[0x15], 128);
        assert_eq!(bytes[0x16] >> 4, 5);
        assert!(bytes[0x02] & (1 << 7) != 0);
    }
}
