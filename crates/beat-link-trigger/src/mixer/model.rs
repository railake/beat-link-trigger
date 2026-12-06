//! What a DJM mixer's controls are set to, as far as its MIDI output and its DJ
//! Link packets have told us.
//!
//! A mixer sends a control's position only when it moves, so every control
//! starts unknown and is filled in as the DJ touches it.

use super::profiles::{Action, Msg, Profile};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

/// The most channels a supported mixer has (the DJM-V10).
pub const MAX_CHANNELS: usize = 6;

/// The value of a "which one is lit" control when none is.
pub const NO_OPTION: u16 = u16::MAX;

/// How many decoded messages the activity log keeps.
const RECENT_LIMIT: usize = 120;

/// MIDI clock ticks per beat.
const CLOCK_PPQN: f64 = 24.0;
/// Ticks averaged for the clock tempo: four beats, which smooths USB jitter.
const CLOCK_WINDOW: usize = 96;
/// A clock that has not ticked for this long has stopped.
const CLOCK_TIMEOUT: Duration = Duration::from_millis(750);

/// A DJ Link on-air report this old no longer describes the mixer.
const LINK_TIMEOUT: Duration = Duration::from_secs(3);

/// A knob on a channel strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Knob {
    Trim,
    Comp,
    High,
    MidHigh,
    Mid,
    MidLow,
    Low,
    /// The Sound Color FX knob (A9, 900NXS2).
    Color,
    /// The Send knob (V10).
    Send,
    /// The Filter knob (V10).
    Filter,
}

impl Knob {
    pub fn label(self) -> &'static str {
        match self {
            Knob::Trim => "TRIM",
            Knob::Comp => "COMP",
            Knob::High => "HI",
            Knob::MidHigh => "HI MID",
            Knob::Mid => "MID",
            Knob::MidLow => "LOW MID",
            Knob::Low => "LOW",
            Knob::Color => "COLOR",
            Knob::Send => "SEND",
            Knob::Filter => "FILTER",
        }
    }

    /// Whether the knob's neutral position is the middle (EQ, Color, Filter)
    /// rather than one end.
    pub fn centered(self) -> bool {
        matches!(
            self,
            Knob::High
                | Knob::MidHigh
                | Knob::Mid
                | Knob::MidLow
                | Knob::Low
                | Knob::Color
                | Knob::Filter
        )
    }

    /// Whether this is one of the EQ bands, which kill at zero.
    pub fn is_eq(self) -> bool {
        matches!(
            self,
            Knob::High | Knob::MidHigh | Knob::Mid | Knob::MidLow | Knob::Low
        )
    }
}

/// One control on the mixer. Channel numbers start at 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Param {
    Knob(u8, Knob),
    Fader(u8),
    /// 0 is A, 64 THRU, 127 B.
    CrossfaderAssign(u8),
    CueA(u8),
    CueB(u8),
    /// The input selector, as an index into [`Profile::inputs`].
    Input(u8),
    /// 0 is fully A (left).
    Crossfader,
    MasterLevel,
    Balance,
    BoothLevel,
    BoothHigh,
    BoothLow,
    /// 0, 64 or 127 for the three curve positions.
    ChannelFaderCurve,
    CrossfaderCurve,
    /// 0 is ISOLATOR, 127 EQ.
    EqCurve,
    MasterCueA,
    MasterCueB,
    LinkCueA,
    LinkCueB,
    PhonesLevelA,
    PhonesMixA,
    PhonesLevelB,
    PhonesMixB,
    MicHigh,
    MicLow,
    MicOn,
    MicTalkover,
    MicReverb,
    MicFxParameter,
    /// The lit Sound Color FX button, as an index into [`Profile::color_fx`].
    ColorFx,
    ColorFxParameter,
    /// The selected Beat FX, as an index into [`Profile::beat_fx`].
    BeatFx,
    /// Where the Beat FX goes, as an index into [`Profile::fx_channels`].
    BeatFxChannel,
    BeatFxLevel,
    BeatFxOn,
    /// 14 bits (coarse and fine halves).
    BeatFxTime,
    BeatFxQuantize,
    BeatFxAuto,
    BeatFxLow,
    BeatFxMid,
    BeatFxHigh,
    BeatLeft,
    BeatRight,
    Tap,
    XPadSlider,
    XPadBeat,
    XPadPress,
    SendReturnSource,
    SendReturnType,
    SendReturnLevel,
    SendReturnOn,
    /// Which channel the send/return (A9: MULTI I/O) takes, as an index into
    /// [`Profile::send_channels`].
    SendReturnChannel,
    IsolatorHigh,
    IsolatorMid,
    IsolatorLow,
    FilterResonance,
    MasterFilter,
    SendTime,
    SendTone,
    SendSizeFeedback,
    SendMasterMix,
}

impl Param {
    /// The control's name as printed on the mixer.
    pub fn label(self) -> String {
        let fixed = match self {
            Param::Knob(ch, knob) => return format!("CH{ch} {}", knob.label()),
            Param::Fader(ch) => return format!("CH{ch} FADER"),
            Param::CrossfaderAssign(ch) => return format!("CH{ch} CROSSFADER ASSIGN"),
            Param::CueA(ch) => return format!("CH{ch} CUE A"),
            Param::CueB(ch) => return format!("CH{ch} CUE B"),
            Param::Input(ch) => return format!("CH{ch} INPUT"),
            Param::Crossfader => "CROSSFADER",
            Param::MasterLevel => "MASTER LEVEL",
            Param::Balance => "BALANCE",
            Param::BoothLevel => "BOOTH MONITOR",
            Param::BoothHigh => "BOOTH HI",
            Param::BoothLow => "BOOTH LOW",
            Param::ChannelFaderCurve => "CH FADER CURVE",
            Param::CrossfaderCurve => "CROSSFADER CURVE",
            Param::EqCurve => "EQ / ISOLATOR",
            Param::MasterCueA => "MASTER CUE A",
            Param::MasterCueB => "MASTER CUE B",
            Param::LinkCueA => "LINK CUE A",
            Param::LinkCueB => "LINK CUE B",
            Param::PhonesLevelA => "PHONES A LEVEL",
            Param::PhonesMixA => "PHONES A MIXING",
            Param::PhonesLevelB => "PHONES B LEVEL",
            Param::PhonesMixB => "PHONES B MIXING",
            Param::MicHigh => "MIC HI",
            Param::MicLow => "MIC LOW",
            Param::MicOn => "MIC ON",
            Param::MicTalkover => "MIC TALK OVER",
            Param::MicReverb => "MIC REVERB",
            Param::MicFxParameter => "MIC FX PARAMETER",
            Param::ColorFx => "COLOR FX",
            Param::ColorFxParameter => "COLOR FX PARAMETER",
            Param::BeatFx => "BEAT FX",
            Param::BeatFxChannel => "BEAT FX CH SELECT",
            Param::BeatFxLevel => "BEAT FX LEVEL/DEPTH",
            Param::BeatFxOn => "BEAT FX ON",
            Param::BeatFxTime => "BEAT FX TIME",
            Param::BeatFxQuantize => "QUANTIZE",
            Param::BeatFxAuto => "AUTO/TAP",
            Param::BeatFxLow => "FX FREQ LOW",
            Param::BeatFxMid => "FX FREQ MID",
            Param::BeatFxHigh => "FX FREQ HI",
            Param::BeatLeft => "BEAT ◀",
            Param::BeatRight => "BEAT ▶",
            Param::Tap => "TAP",
            Param::XPadSlider => "X-PAD",
            Param::XPadBeat => "X-PAD BEAT",
            Param::XPadPress => "X-PAD PRESS",
            Param::SendReturnSource => "SEND/RETURN SOURCE",
            Param::SendReturnType => "SEND/RETURN TYPE",
            Param::SendReturnLevel => "SEND/RETURN LEVEL",
            Param::SendReturnOn => "SEND/RETURN ON",
            Param::SendReturnChannel => "SEND CH SELECT",
            Param::IsolatorHigh => "ISOLATOR HI",
            Param::IsolatorMid => "ISOLATOR MID",
            Param::IsolatorLow => "ISOLATOR LOW",
            Param::FilterResonance => "FILTER RESONANCE",
            Param::MasterFilter => "MASTER FILTER",
            Param::SendTime => "SEND TIME",
            Param::SendTone => "SEND TONE",
            Param::SendSizeFeedback => "SEND SIZE/FEEDBACK",
            Param::SendMasterMix => "SEND MASTER MIX",
        };
        fixed.to_string()
    }
}

/// A control's last known value and when it arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub value: u16,
    pub changed: Instant,
}

/// One message from the mixer, for the activity log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Logged {
    pub at: Instant,
    pub bytes: [u8; 3],
    /// What it set, or `None` if the profile does not know the message.
    pub meaning: Option<String>,
}

/// What the mixer last reported over DJ Link (its on-air packets).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkReport {
    pub mixer_name: String,
    pub device_number: u8,
    /// One entry per channel the report covers (4 or 6).
    pub on_air: Vec<bool>,
    /// Whether each of channels 1–4 is carrying audio (DJM-A9 only).
    pub signal: Option<[bool; 4]>,
    /// Whether the master output is carrying audio (DJM-A9 only).
    pub master_signal: Option<bool>,
    pub received: Instant,
}

/// Tempo from the mixer's MIDI clock (its Beat FX BPM).
#[derive(Debug, Clone, Default)]
struct ClockTracker {
    /// Tick timestamps in microseconds, oldest first.
    ticks: VecDeque<u64>,
    last: Option<Instant>,
}

impl ClockTracker {
    fn tick(&mut self, micros: u64, now: Instant) {
        if self
            .last
            .is_some_and(|l| now.duration_since(l) > CLOCK_TIMEOUT)
        {
            self.ticks.clear();
        }
        self.last = Some(now);
        if self.ticks.back().is_some_and(|&b| micros <= b) {
            // Timestamps went backwards (a new connection): start over.
            self.ticks.clear();
        }
        self.ticks.push_back(micros);
        while self.ticks.len() > CLOCK_WINDOW + 1 {
            self.ticks.pop_front();
        }
    }

    fn bpm(&self, now: Instant) -> Option<f64> {
        if self
            .last
            .map_or(true, |l| now.duration_since(l) > CLOCK_TIMEOUT)
            || self.ticks.len() < 25
        {
            return None;
        }
        let span = (self.ticks.back()? - self.ticks.front()?) as f64 / 1_000_000.0;
        let intervals = (self.ticks.len() - 1) as f64;
        (span > 0.0).then(|| 60.0 / (span / intervals * CLOCK_PPQN))
    }
}

/// Everything known about the mixer's controls.
#[derive(Debug, Clone, Default)]
pub struct MixerState {
    values: HashMap<Param, Reading>,
    /// Coarse halves of 14-bit values waiting for their fine half.
    coarse: HashMap<Param, u8>,
    /// Messages the profile does not know: (status, data 1) → last data 2.
    unmapped: BTreeMap<(u8, u8), Reading>,
    recent: VecDeque<Logged>,
    clock: ClockTracker,
    /// The MIDI channel the mixer sends on (1–16), once a message has arrived.
    pub midi_channel: Option<u8>,
    /// When the last control message arrived. A mixer whose MIDI ON/OFF button
    /// is off sends only its clock, so this stays `None` until it is turned on.
    pub last_message: Option<Instant>,
    /// Whether the mixer's MIDI START/STOP last sent start (`true`) or stop.
    pub midi_started: Option<bool>,
    pub link: Option<LinkReport>,
}

impl MixerState {
    /// A control's last known value.
    pub fn get(&self, param: Param) -> Option<Reading> {
        self.values.get(&param).copied()
    }

    /// A control's last known value, scaled to 0.0–1.0 (from the 7-bit range).
    pub fn level(&self, param: Param) -> Option<f32> {
        self.get(param).map(|r| f32::from(r.value.min(127)) / 127.0)
    }

    /// Whether a button is lit.
    pub fn is_on(&self, param: Param) -> Option<bool> {
        self.get(param).map(|r| r.value > 0)
    }

    /// The selected option of a select-style control, if known and any is lit.
    pub fn option(&self, param: Param) -> Option<u16> {
        self.get(param).map(|r| r.value).filter(|&v| v != NO_OPTION)
    }

    /// Every control whose position is known.
    pub fn known(&self) -> impl Iterator<Item = (Param, Reading)> + '_ {
        self.values.iter().map(|(p, r)| (*p, *r))
    }

    /// When any control last changed (for animating changes).
    pub fn last_change(&self) -> Option<Instant> {
        self.values.values().map(|r| r.changed).max()
    }

    /// Messages the profile could not decode, newest value of each.
    pub fn unmapped(&self) -> impl Iterator<Item = (&(u8, u8), &Reading)> {
        self.unmapped.iter()
    }

    /// The decoded message log, oldest first.
    pub fn recent(&self) -> impl DoubleEndedIterator<Item = &Logged> {
        self.recent.iter()
    }

    /// The tempo of the mixer's MIDI clock, while it runs.
    pub fn clock_bpm(&self, now: Instant) -> Option<f64> {
        self.clock.bpm(now)
    }

    /// Whether the mixer's MIDI clock is arriving (mixers send it even while
    /// their MIDI ON/OFF button is off).
    pub fn clock_running(&self, now: Instant) -> bool {
        self.clock
            .last
            .is_some_and(|l| now.saturating_duration_since(l) <= CLOCK_TIMEOUT)
    }

    /// The DJ Link report, if it is recent.
    pub fn link_report(&self, now: Instant) -> Option<&LinkReport> {
        self.link
            .as_ref()
            .filter(|l| now.duration_since(l.received) < LINK_TIMEOUT)
    }

    /// Forget every control's position (a different mixer or profile).
    pub fn clear_controls(&mut self) {
        self.values.clear();
        self.coarse.clear();
        self.unmapped.clear();
        self.recent.clear();
        self.midi_channel = None;
    }

    fn set(&mut self, param: Param, value: u16, now: Instant) {
        self.values.insert(
            param,
            Reading {
                value,
                changed: now,
            },
        );
    }

    /// Apply one complete MIDI message (status byte first). `micros` is the
    /// driver's timestamp, used for the clock tempo.
    pub fn apply_midi(&mut self, profile: &Profile, bytes: &[u8], micros: u64, now: Instant) {
        let Some(&status) = bytes.first() else { return };
        match status {
            0xf8 => {
                self.clock.tick(micros, now);
                return;
            }
            // MIDI START/STOP (continue counts as start).
            0xfa | 0xfb => {
                self.midi_started = Some(true);
                return;
            }
            0xfc => {
                self.midi_started = Some(false);
                return;
            }
            // Other system messages carry no control positions.
            0xf0..=0xff => return,
            _ => {}
        }
        let (d1, d2) = (
            bytes.get(1).copied().unwrap_or(0),
            bytes.get(2).copied().unwrap_or(0),
        );
        self.last_message = Some(now);
        self.midi_channel = Some((status & 0x0f) + 1);
        let msg = match status & 0xf0 {
            0xb0 => Some((Msg::Cc(d1), d2)),
            0x90 => Some((Msg::Note(d1), d2)),
            0x80 => Some((Msg::Note(d1), 0)),
            _ => None,
        };
        let meaning =
            msg.and_then(|(m, v)| profile.action(m).map(|a| self.perform(profile, a, v, now)));
        if meaning.is_none() {
            self.unmapped.insert(
                (status & 0xf0, d1),
                Reading {
                    value: u16::from(d2),
                    changed: now,
                },
            );
        }
        self.recent.push_back(Logged {
            at: now,
            bytes: [status, d1, d2],
            meaning,
        });
        while self.recent.len() > RECENT_LIMIT {
            self.recent.pop_front();
        }
    }

    /// Carry out a decoded action; returns what it means, for the log.
    fn perform(&mut self, profile: &Profile, action: Action, value: u8, now: Instant) -> String {
        let v = u16::from(value);
        match action {
            Action::Value(p) => {
                self.set(p, v, now);
                format!("{} = {value}", p.label())
            }
            Action::Select(p, option) => {
                if value > 0 {
                    self.set(p, option, now);
                }
                format!("{} → {}", p.label(), profile.option_label(p, option))
            }
            Action::Latch(p, option) => {
                if value > 0 {
                    self.set(p, option, now);
                } else if self.get(p).map_or(true, |r| r.value == option) {
                    self.set(p, NO_OPTION, now);
                }
                format!(
                    "{} {} {}",
                    p.label(),
                    profile.option_label(p, option),
                    if value > 0 { "on" } else { "off" }
                )
            }
            Action::Coarse(p) => {
                self.coarse.insert(p, value);
                let fine = self.get(p).map(|r| r.value & 0x7f).unwrap_or(0);
                self.set(p, (v << 7) | fine, now);
                format!("{} = {}", p.label(), (v << 7) | fine)
            }
            Action::Fine(p) => {
                let coarse = self
                    .coarse
                    .get(&p)
                    .copied()
                    .map(u16::from)
                    .unwrap_or_else(|| self.get(p).map(|r| r.value >> 7).unwrap_or(0));
                self.set(p, (coarse << 7) | v, now);
                format!("{} = {}", p.label(), (coarse << 7) | v)
            }
        }
    }

    /// Read a DJ Link packet on the beat port; only mixers' on-air reports matter.
    pub fn apply_link_packet(&mut self, bytes: &[u8], now: Instant) {
        if bytes.len() < 0x2d || bytes[0x0a] != ON_AIR_TYPE {
            return;
        }
        let name: String = bytes[0x0b..0x1f]
            .iter()
            .take_while(|b| **b != 0)
            .map(|b| char::from(*b))
            .collect();
        let mut on_air: Vec<bool> = bytes[0x24..0x28].iter().map(|b| *b != 0).collect();
        let six_channel = bytes.len() >= 0x35;
        if six_channel {
            on_air.extend(bytes[0x2d..0x2f].iter().map(|b| *b != 0));
        }
        // Only the DJM-A9 is known to use the bytes between the two channel groups
        // for audio-present flags (see RUST-REWRITE.md).
        let a9 = six_channel && name == "DJM-A9";
        let signal = a9.then(|| {
            [
                bytes[0x28] != 0,
                bytes[0x29] != 0,
                bytes[0x2a] != 0,
                bytes[0x2b] != 0,
            ]
        });
        let master_signal = a9.then(|| bytes[0x2c] != 0);
        self.link = Some(LinkReport {
            mixer_name: name,
            device_number: bytes[0x21],
            on_air,
            signal,
            master_signal,
            received: now,
        });
    }
}

/// The packet type of a mixer's on-air report (port 50001).
const ON_AIR_TYPE: u8 = 0x03;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixer::profiles;

    fn a9() -> &'static Profile {
        profiles::find("DJM-A9").unwrap()
    }

    #[test]
    fn controls_start_unknown_and_follow_messages() {
        let now = Instant::now();
        let mut s = MixerState::default();
        assert_eq!(s.get(Param::Fader(1)), None);
        s.apply_midi(a9(), &[0xb0, 17, 100], 0, now);
        assert_eq!(s.get(Param::Fader(1)).map(|r| r.value), Some(100));
        s.apply_midi(a9(), &[0xb0, 2, 0], 0, now);
        assert_eq!(s.get(Param::Knob(1, Knob::High)).map(|r| r.value), Some(0));
        assert_eq!(s.midi_channel, Some(1));
    }

    #[test]
    fn select_buttons_keep_the_last_choice() {
        let now = Instant::now();
        let mut s = MixerState::default();
        s.apply_midi(a9(), &[0x90, 3, 127], 0, now);
        let ch3 = s.option(Param::BeatFxChannel).unwrap();
        assert_eq!(a9().option_label(Param::BeatFxChannel, ch3), "CH3");
        // The release of a radio button does not clear the choice.
        s.apply_midi(a9(), &[0x80, 3, 0], 0, now);
        assert_eq!(s.option(Param::BeatFxChannel), Some(ch3));
    }

    #[test]
    fn latched_buttons_clear_when_the_lit_one_turns_off() {
        let now = Instant::now();
        let mut s = MixerState::default();
        let profile = a9();
        let (first, second) = (
            profile.color_fx_message(0).unwrap(),
            profile.color_fx_message(1).unwrap(),
        );
        s.apply_midi(profile, &[first.0, first.1, 127], 0, now);
        assert_eq!(s.option(Param::ColorFx), Some(0));
        // Turning off a button that is not lit leaves the lit one alone.
        s.apply_midi(profile, &[second.0, second.1, 0], 0, now);
        assert_eq!(s.option(Param::ColorFx), Some(0));
        s.apply_midi(profile, &[first.0, first.1, 0], 0, now);
        assert_eq!(s.option(Param::ColorFx), None);
        assert!(
            s.get(Param::ColorFx).is_some(),
            "known to be off, not unknown"
        );
    }

    #[test]
    fn fourteen_bit_values_combine_both_halves() {
        let now = Instant::now();
        let mut s = MixerState::default();
        s.apply_midi(a9(), &[0xb0, 13, 0x12], 0, now);
        s.apply_midi(a9(), &[0xb0, 45, 0x34], 0, now);
        assert_eq!(
            s.get(Param::BeatFxTime).map(|r| r.value),
            Some((0x12 << 7) | 0x34)
        );
    }

    #[test]
    fn unknown_messages_are_kept_for_inspection() {
        let now = Instant::now();
        let mut s = MixerState::default();
        s.apply_midi(a9(), &[0xb0, 127, 9], 0, now);
        assert_eq!(s.unmapped().count(), 1);
        assert!(s.recent().last().unwrap().meaning.is_none());
    }

    #[test]
    fn clock_ticks_give_the_tempo() {
        let start = Instant::now();
        let mut s = MixerState::default();
        // 120 BPM: 24 ticks per half second.
        let interval = 500_000 / 24;
        for i in 0..60u64 {
            s.apply_midi(a9(), &[0xf8], 1_000 + i * interval, start);
        }
        let bpm = s.clock_bpm(start).unwrap();
        assert!((bpm - 120.0).abs() < 0.1, "{bpm}");
        // The clock alone means the mixer's MIDI ON/OFF is still off.
        assert!(s.clock_running(start));
        assert_eq!(s.last_message, None);
        assert!(!s.clock_running(start + Duration::from_secs(2)));
    }

    #[test]
    fn midi_start_and_stop_are_followed() {
        let now = Instant::now();
        let mut s = MixerState::default();
        assert_eq!(s.midi_started, None);
        s.apply_midi(a9(), &[0xfa], 0, now);
        assert_eq!(s.midi_started, Some(true));
        s.apply_midi(a9(), &[0xfc], 0, now);
        assert_eq!(s.midi_started, Some(false));
        assert_eq!(
            s.last_message, None,
            "start and stop are not control messages"
        );
    }

    #[test]
    fn a9_on_air_report_carries_signal_flags() {
        let now = Instant::now();
        let mut p = vec![0u8; 0x35];
        p[0x0a] = 0x03;
        p[0x0b..0x11].copy_from_slice(b"DJM-A9");
        p[0x21] = 33;
        p[0x24] = 1; // channel 1 on air
        p[0x29] = 1; // channel 2 has audio
        p[0x2c] = 1; // master has audio
        p[0x2e] = 1; // channel 6 on air
        let mut s = MixerState::default();
        s.apply_link_packet(&p, now);
        let r = s.link_report(now).unwrap();
        assert_eq!(r.mixer_name, "DJM-A9");
        assert_eq!(r.on_air, vec![true, false, false, false, false, true]);
        assert_eq!(r.signal, Some([false, true, false, false]));
        assert_eq!(r.master_signal, Some(true));
    }

    #[test]
    fn four_channel_on_air_report_has_no_signal_flags() {
        let now = Instant::now();
        let mut p = vec![0u8; 0x2d];
        p[0x0a] = 0x03;
        p[0x0b..0x16].copy_from_slice(b"DJM-900NXS2");
        p[0x25] = 1;
        let mut s = MixerState::default();
        s.apply_link_packet(&p, now);
        let r = s.link_report(now).unwrap();
        assert_eq!(r.on_air, vec![false, true, false, false]);
        assert_eq!(r.signal, None);
    }
}
