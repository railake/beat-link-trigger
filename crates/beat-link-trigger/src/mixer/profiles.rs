//! What each supported DJM mixer sends over USB MIDI, and how its controls are
//! laid out.
//!
//! Sources, best first:
//!
//! * rekordbox 7's own mapping files (`rekordbox.app/Contents/Resources/MidiMappings/`
//!   `DJM-A9.midi.csv`, `DJM-900NXS2.midi.csv`, `DJM-V10.midi.csv`). They give the
//!   faders, crossfader, master, booth, Beat FX, headphone, mic and input
//!   selector messages, and the DJM-900NXS2's channel knobs.
//! * The LX Studio surfaces for the DJM-A9 and DJM-V10 (tested by their authors on
//!   the hardware), which give the A9's and V10's channel knobs, cue buttons and
//!   second headphone. The A9's channel knobs use the same numbers rekordbox lists
//!   for the DJM-900NXS2.
//! * The DJM-A9 itself, checked on hardware where noted.
//!
//! Every mixer sends on the MIDI channel chosen in its My Settings (channel 1 by
//! default); messages on any channel are accepted.

use super::model::{Knob, Param, NO_OPTION};
use std::collections::HashMap;
use std::sync::OnceLock;

/// A MIDI message, without its channel or value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Msg {
    Cc(u8),
    Note(u8),
}

/// What a message does to the mixer's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// The value is the control's position (0–127), or a button's state.
    Value(Param),
    /// One of a group of radio buttons or a selector knob: any non-zero value
    /// selects `option`.
    Select(Param, u16),
    /// One of a group of buttons of which at most one is lit (Color FX): a
    /// non-zero value lights `option`, zero turns it off if it was the lit one.
    Latch(Param, u16),
    /// The coarse and fine halves of a 14-bit value.
    Coarse(Param),
    Fine(Param),
}

/// One mixer model.
#[derive(Debug)]
pub struct Profile {
    /// The model name, as the mixer names itself on DJ Link and USB.
    pub model: &'static str,
    pub channels: u8,
    /// The knobs on each channel strip, top to bottom.
    pub strip: &'static [Knob],
    /// Whether channels have a second (B) headphone cue.
    pub cue_b: bool,
    /// Whether there is a second (B) headphone output.
    pub phones_b: bool,
    /// The input selector positions.
    pub inputs: &'static [&'static str],
    pub beat_fx: &'static [&'static str],
    /// Beat FX channel select positions.
    pub fx_channels: &'static [&'static str],
    pub color_fx: &'static [&'static str],
    /// What the send/return section is called on the panel.
    pub send_return: &'static str,
    /// Send/return channel select positions, if it has one.
    pub send_channels: &'static [&'static str],
    /// Where the mapping comes from, for the page's footnote.
    pub source: &'static str,
    map: HashMap<Msg, Action>,
}

impl Profile {
    /// What a message means on this mixer.
    pub fn action(&self, msg: Msg) -> Option<Action> {
        self.map.get(&msg).copied()
    }

    /// The name of option `option` of a select-style control.
    pub fn option_label(&self, param: Param, option: u16) -> String {
        if option == NO_OPTION {
            return "none".into();
        }
        let list: &[&str] = match param {
            Param::Input(_) => self.inputs,
            Param::BeatFx => self.beat_fx,
            Param::BeatFxChannel => self.fx_channels,
            Param::ColorFx => self.color_fx,
            Param::SendReturnChannel => self.send_channels,
            _ => &[],
        };
        list.get(usize::from(option))
            .map(|s| s.to_string())
            .unwrap_or_else(|| option.to_string())
    }

    /// The status byte (channel 1) and number of the message that lights Color FX
    /// button `option`.
    #[cfg(test)]
    pub fn color_fx_message(&self, option: u16) -> Option<(u8, u8)> {
        self.map
            .iter()
            .find(|(_, a)| **a == Action::Latch(Param::ColorFx, option))
            .map(|(m, _)| match m {
                Msg::Cc(n) => (0xb0, *n),
                Msg::Note(n) => (0x90, *n),
            })
    }

    /// Whether this mixer has (and reports) a control.
    pub fn reports(&self, param: Param) -> bool {
        self.map.values().any(|a| match *a {
            Action::Value(p)
            | Action::Select(p, _)
            | Action::Latch(p, _)
            | Action::Coarse(p)
            | Action::Fine(p) => p == param,
        })
    }

    /// How many messages this profile decodes.
    pub fn message_count(&self) -> usize {
        self.map.len()
    }
}

/// Every supported mixer, in the order the profile menu lists them.
pub fn all() -> &'static [Profile] {
    static PROFILES: OnceLock<Vec<Profile>> = OnceLock::new();
    PROFILES.get_or_init(|| vec![djm_a9(), djm_v10(), djm_900nxs2(), xone_96()])
}

/// The profile for a model name.
pub fn find(model: &str) -> Option<&'static Profile> {
    all().iter().find(|p| p.model.eq_ignore_ascii_case(model))
}

/// The profile whose model appears in a MIDI port or device name.
pub fn detect(name: &str) -> Option<&'static Profile> {
    let name = name.to_ascii_uppercase();
    // Longest first, so "DJM-V10-LF" or "DJM-900NXS2" never match a shorter model.
    let mut candidates: Vec<&Profile> = all().iter().collect();
    candidates.sort_by_key(|p| std::cmp::Reverse(p.model.len()));
    candidates.into_iter().find(|p| {
        let model = p.model.to_ascii_uppercase();
        name.contains(&model)
            // Port names often drop the colon: "Xone96 MIDI", "XONE-96".
            || (p.model == "Xone:96"
                && (name.contains("XONE96") || name.contains("XONE-96") || name.contains("XONE 96")))
    })
}

/// The profile used when nothing identifies the mixer: the DJM-900NXS2's map is
/// the one most other DJMs share.
pub fn fallback() -> &'static Profile {
    find("DJM-900NXS2").expect("built-in profile")
}

/// Builds a profile's message table.
#[derive(Default)]
struct Map(HashMap<Msg, Action>);

impl Map {
    fn cc(&mut self, number: u8, param: Param) -> &mut Self {
        self.0.insert(Msg::Cc(number), Action::Value(param));
        self
    }

    fn note(&mut self, number: u8, param: Param) -> &mut Self {
        self.0.insert(Msg::Note(number), Action::Value(param));
        self
    }

    /// One message per channel, in channel order.
    fn per_channel(
        &mut self,
        kind: fn(u8) -> Msg,
        numbers: &[u8],
        param: fn(u8) -> Param,
    ) -> &mut Self {
        for (i, n) in numbers.iter().enumerate() {
            self.0.insert(kind(*n), Action::Value(param(i as u8 + 1)));
        }
        self
    }

    /// A knob on every channel strip.
    fn knob(&mut self, knob: Knob, numbers: &[u8]) -> &mut Self {
        for (i, n) in numbers.iter().enumerate() {
            self.0
                .insert(Msg::Cc(*n), Action::Value(Param::Knob(i as u8 + 1, knob)));
        }
        self
    }

    /// Radio buttons or selector positions, in option order.
    fn select(&mut self, kind: fn(u8) -> Msg, numbers: &[u8], param: Param) -> &mut Self {
        for (i, n) in numbers.iter().enumerate() {
            self.0.insert(kind(*n), Action::Select(param, i as u16));
        }
        self
    }

    /// Buttons of which at most one is lit, in option order.
    fn latch(&mut self, kind: fn(u8) -> Msg, numbers: &[u8], param: Param) -> &mut Self {
        for (i, n) in numbers.iter().enumerate() {
            self.0.insert(kind(*n), Action::Latch(param, i as u16));
        }
        self
    }

    /// An input selector per channel: `numbers[channel - 1][option]`.
    fn inputs(&mut self, numbers: &[&[u8]]) -> &mut Self {
        for (i, row) in numbers.iter().enumerate() {
            self.select(Msg::Note, row, Param::Input(i as u8 + 1));
        }
        self
    }

    fn wide(&mut self, coarse: u8, fine: u8, param: Param) -> &mut Self {
        self.0.insert(Msg::Cc(coarse), Action::Coarse(param));
        self.0.insert(Msg::Cc(fine), Action::Fine(param));
        self
    }

    fn done(&mut self) -> HashMap<Msg, Action> {
        std::mem::take(&mut self.0)
    }
}

/// Messages the DJM-A9 and DJM-900NXS2 share.
fn shared_a9_900(m: &mut Map) {
    m.knob(Knob::Trim, &[1, 6, 12, 80])
        .knob(Knob::High, &[2, 7, 14, 81])
        .knob(Knob::Mid, &[3, 8, 15, 92])
        .knob(Knob::Low, &[4, 9, 21, 82])
        .knob(Knob::Color, &[5, 10, 22, 83])
        .per_channel(Msg::Cc, &[17, 18, 19, 20], Param::Fader)
        .per_channel(Msg::Cc, &[65, 66, 67, 68], Param::CrossfaderAssign)
        .cc(11, Param::Crossfader)
        .cc(94, Param::ChannelFaderCurve)
        .cc(95, Param::CrossfaderCurve)
        .cc(24, Param::MasterLevel)
        .cc(23, Param::Balance)
        .cc(33, Param::EqCurve)
        .cc(25, Param::BoothLevel)
        .cc(76, Param::BeatLeft)
        .cc(77, Param::BeatRight)
        .cc(69, Param::BeatFxAuto)
        .cc(78, Param::Tap)
        .cc(104, Param::BeatFxLow)
        .cc(103, Param::BeatFxMid)
        .cc(102, Param::BeatFxHigh)
        .note(118, Param::BeatFxQuantize)
        .wide(13, 45, Param::BeatFxTime)
        .cc(91, Param::BeatFxLevel)
        .cc(116, Param::XPadSlider)
        .cc(117, Param::XPadBeat)
        .cc(111, Param::SendReturnSource)
        .cc(112, Param::SendReturnType)
        .cc(113, Param::SendReturnLevel)
        .cc(64, Param::SendReturnOn)
        .cc(30, Param::MicHigh)
        .cc(31, Param::MicLow)
        .cc(108, Param::ColorFxParameter)
        .cc(27, Param::PhonesMixA)
        .cc(26, Param::PhonesLevelA);
}

fn djm_a9() -> Profile {
    let mut m = Map::default();
    shared_a9_900(&mut m);
    // Beat FX select: each effect has its own message (rekordbox).
    m.select(
        Msg::Cc,
        &[42, 55, 51, 43, 62, 54, 50, 57, 59, 58, 53, 46, 47, 61],
        Param::BeatFx,
    )
    .select(Msg::Note, &[1, 2, 3, 4, 5, 6, 7, 8], Param::BeatFxChannel)
    .cc(114, Param::BeatFxOn)
    // Two headphone outputs: cue buttons for each (LX).
    .per_channel(Msg::Note, &[10, 11, 12, 13], Param::CueA)
    .per_channel(Msg::Note, &[16, 17, 18, 19], Param::CueB)
    .note(14, Param::MasterCueA)
    .note(20, Param::MasterCueB)
    .note(15, Param::LinkCueA)
    .note(21, Param::LinkCueB)
    .cc(85, Param::PhonesMixB)
    .cc(86, Param::PhonesLevelB)
    .cc(109, Param::BoothHigh)
    .cc(110, Param::BoothLow)
    .latch(Msg::Note, &[85, 105, 106, 107, 86, 87], Param::ColorFx)
    .select(
        Msg::Cc,
        &[34, 35, 36, 37, 38, 39, 40, 41],
        Param::SendReturnChannel,
    )
    .note(98, Param::MicOn)
    .note(97, Param::MicTalkover)
    .note(96, Param::MicReverb)
    .cc(100, Param::MicFxParameter)
    .inputs(&[
        &[0x32, 0x33, 0x34, 0x35, 0x42, 0x43, 0x4a, 0x51],
        &[0x36, 0x37, 0x38, 0x39, 0x44, 0x45, 0x4b, 0x52],
        &[0x3a, 0x3b, 0x3c, 0x3d, 0x46, 0x47, 0x4c, 0x53],
        &[0x3e, 0x3f, 0x40, 0x41, 0x48, 0x49, 0x4d, 0x54],
    ]);
    Profile {
        model: "DJM-A9",
        channels: 4,
        strip: &[Knob::Trim, Knob::High, Knob::Mid, Knob::Low, Knob::Color],
        cue_b: true,
        phones_b: true,
        inputs: &[
            "DIGITAL",
            "LINE",
            "PHONO",
            "USB A",
            "USB B",
            "RETURN",
            "USB",
            "BLUETOOTH",
        ],
        beat_fx: &[
            "DELAY",
            "ECHO",
            "PING PONG",
            "SPIRAL",
            "HELIX",
            "REVERB",
            "FLANGER",
            "PHASER",
            "FILTER",
            "TRIPLET FILTER",
            "TRANS",
            "ROLL",
            "TRIPLET ROLL",
            "MOBIUS",
        ],
        fx_channels: &["CH1", "CH2", "CH3", "CH4", "MIC", "CF.A", "CF.B", "MASTER"],
        color_fx: &["SPACE", "DUB ECHO", "CRUSH", "SWEEP", "NOISE", "FILTER"],
        send_return: "MULTI I/O",
        send_channels: &["CH1", "CH2", "CH3", "CH4", "MIC", "CF.A", "CF.B", "MASTER"],
        source: "rekordbox 7's DJM-A9 and DJM-900NXS2 MIDI maps, and the LX Studio DJM-A9 surface",
        map: m.done(),
    }
}

fn djm_900nxs2() -> Profile {
    let mut m = Map::default();
    shared_a9_900(&mut m);
    m.select(
        Msg::Cc,
        &[42, 55, 51, 43, 54, 53, 59, 50, 57, 47, 58, 46, 61, 62],
        Param::BeatFx,
    )
    .select(
        Msg::Cc,
        &[34, 35, 36, 37, 38, 39, 40, 41],
        Param::BeatFxChannel,
    )
    .cc(114, Param::XPadPress)
    .per_channel(Msg::Cc, &[70, 71, 72, 73], Param::CueA)
    .cc(74, Param::MasterCueA)
    .cc(115, Param::LinkCueA)
    .latch(Msg::Cc, &[85, 105, 106, 107, 86, 87], Param::ColorFx)
    .inputs(&[
        &[0x32, 0x33, 0x34, 0x35, 0x42, 0x43],
        &[0x36, 0x37, 0x38, 0x39, 0x44, 0x45],
        &[0x3a, 0x3b, 0x3c, 0x3d, 0x46, 0x47],
        &[0x3e, 0x3f, 0x40, 0x41, 0x48, 0x49],
    ]);
    Profile {
        model: "DJM-900NXS2",
        channels: 4,
        strip: &[Knob::Trim, Knob::High, Knob::Mid, Knob::Low, Knob::Color],
        cue_b: false,
        phones_b: false,
        inputs: &["DIGITAL", "LINE", "PHONO", "USB A", "USB B", "RETURN"],
        beat_fx: &[
            "DELAY",
            "ECHO",
            "PING PONG",
            "SPIRAL",
            "REVERB",
            "TRANS",
            "FILTER",
            "FLANGER",
            "PHASER",
            "PITCH",
            "SLIP ROLL",
            "ROLL",
            "VINYL BRAKE",
            "HELIX",
        ],
        fx_channels: &["CH1", "CH2", "CH3", "CH4", "MIC", "CF.A", "CF.B", "MASTER"],
        color_fx: &["NOISE", "SPACE", "SWEEP", "DUB ECHO", "CRUSH", "FILTER"],
        send_return: "SEND/RETURN",
        send_channels: &[],
        source: "rekordbox 7's DJM-900NXS2 MIDI map",
        map: m.done(),
    }
}

fn djm_v10() -> Profile {
    let mut m = Map::default();
    m.knob(Knob::Trim, &[1, 6, 12, 80, 96, 119])
        .knob(Knob::Comp, &[70, 71, 72, 73, 74, 75])
        .knob(Knob::High, &[2, 7, 14, 81, 48, 56])
        .knob(Knob::MidHigh, &[3, 8, 15, 92, 49, 60])
        .knob(Knob::MidLow, &[28, 29, 16, 93, 52, 89])
        .knob(Knob::Low, &[4, 9, 21, 82, 63, 90])
        .knob(Knob::Send, &[5, 10, 22, 83, 101, 118])
        .knob(Knob::Filter, &[32, 33, 34, 35, 36, 37])
        .per_channel(Msg::Cc, &[17, 18, 19, 20, 109, 110], Param::Fader)
        .per_channel(Msg::Cc, &[65, 66, 67, 68, 84, 88], Param::CrossfaderAssign)
        .per_channel(Msg::Note, &[7, 8, 9, 10, 11, 12], Param::CueA)
        .per_channel(Msg::Note, &[22, 23, 24, 25, 26, 27], Param::CueB)
        .note(30, Param::MasterCueA)
        .note(28, Param::MasterCueB)
        .note(31, Param::LinkCueA)
        .note(29, Param::LinkCueB)
        .cc(11, Param::Crossfader)
        .cc(94, Param::ChannelFaderCurve)
        .cc(95, Param::CrossfaderCurve)
        .cc(24, Param::MasterLevel)
        .cc(25, Param::BoothLevel)
        .cc(111, Param::BoothHigh)
        .cc(115, Param::BoothLow)
        .cc(39, Param::IsolatorHigh)
        .cc(40, Param::IsolatorMid)
        .cc(41, Param::IsolatorLow)
        .cc(38, Param::MasterFilter)
        .cc(44, Param::FilterResonance)
        .cc(105, Param::SendTime)
        .cc(106, Param::SendTone)
        .cc(108, Param::SendSizeFeedback)
        .cc(107, Param::SendMasterMix)
        .cc(113, Param::SendReturnLevel)
        .cc(116, Param::XPadSlider)
        .cc(117, Param::XPadBeat)
        .cc(76, Param::BeatLeft)
        .cc(77, Param::BeatRight)
        .cc(78, Param::Tap)
        .wide(13, 45, Param::BeatFxTime)
        .cc(104, Param::BeatFxLow)
        .cc(103, Param::BeatFxMid)
        .cc(102, Param::BeatFxHigh)
        .select(
            Msg::Cc,
            &[42, 55, 51, 43, 62, 54, 58, 50, 57, 59, 53, 46, 47, 61],
            Param::BeatFx,
        )
        .select(Msg::Note, &[1, 2, 3, 4, 5, 6, 16, 17], Param::BeatFxChannel)
        .cc(91, Param::BeatFxLevel)
        .cc(114, Param::BeatFxOn)
        .note(118, Param::BeatFxQuantize)
        .cc(79, Param::MicTalkover)
        .cc(30, Param::MicHigh)
        .cc(31, Param::MicLow)
        .cc(27, Param::PhonesMixA)
        .cc(26, Param::PhonesLevelA)
        .cc(85, Param::PhonesMixB)
        .cc(86, Param::PhonesLevelB);
    Profile {
        model: "DJM-V10",
        channels: 6,
        strip: &[Knob::Trim, Knob::Comp, Knob::High, Knob::MidHigh, Knob::MidLow, Knob::Low, Knob::Send, Knob::Filter],
        cue_b: true,
        phones_b: true,
        inputs: &[],
        beat_fx: &["DELAY", "ECHO", "PING PONG", "SPIRAL", "HELIX", "REVERB", "SHIMMER", "FLANGER", "PHASER", "FILTER", "TRANS", "ROLL", "PITCH", "VINYL BRAKE"],
        fx_channels: &["CH1", "CH2", "CH3", "CH4", "CH5", "CH6", "MIC", "MASTER"],
        color_fx: &[],
        send_return: "SEND",
        send_channels: &[],
        source: "the LX Studio DJM-V10 surface and rekordbox 7's DJM-V10 MIDI map (not checked on hardware here)",
        map: m.done(),
    }
}

/// Allen & Heath Xone:96. Only the channel faders and cross-fader are documented
/// to leave over USB MIDI (used by BLT's classic Xone On-Air show); the rest of
/// the panel is drawn for the look, without positions until a richer map is known.
fn xone_96() -> Profile {
    let mut m = Map::default();
    m.per_channel(Msg::Cc, &[0, 1, 2, 3], Param::Fader)
        .cc(4, Param::Crossfader);
    Profile {
        model: "Xone:96",
        channels: 4,
        // Only faders and the cross-fader leave over MIDI; EQ/filter knobs are drawn
        // without positions (see the Xone panel).
        strip: &[],
        cue_b: false,
        phones_b: false,
        inputs: &[],
        beat_fx: &[],
        fx_channels: &[],
        color_fx: &[],
        send_return: "",
        send_channels: &[],
        source: "the Xone:96 MIDI implementation (faders CC 0–3, cross-fader CC 4 on MIDI channel 16 by default; the manual lists the cross-fader as CC 5 but the mixer sends 4)",
        map: m.done(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_detected_from_port_names() {
        assert_eq!(detect("DJM-A9").map(|p| p.model), Some("DJM-A9"));
        assert_eq!(
            detect("Pioneer DJM-900NXS2 MIDI").map(|p| p.model),
            Some("DJM-900NXS2")
        );
        assert_eq!(detect("djm-v10-lf").map(|p| p.model), Some("DJM-V10"));
        assert_eq!(detect("Xone:96 MIDI").map(|p| p.model), Some("Xone:96"));
        assert_eq!(detect("XONE96").map(|p| p.model), Some("Xone:96"));
        assert_eq!(detect("IAC Driver Bus 1").map(|p| p.model), None);
    }

    #[test]
    fn option_lists_cover_every_select_message() {
        for profile in all() {
            for action in profile.map.values() {
                if let Action::Select(param, option) | Action::Latch(param, option) = *action {
                    let label = profile.option_label(param, option);
                    assert_ne!(
                        label,
                        option.to_string(),
                        "{} has no label for {param:?} option {option}",
                        profile.model
                    );
                }
            }
        }
    }

    #[test]
    fn strip_knobs_exist_for_every_channel() {
        for profile in all() {
            for ch in 1..=profile.channels {
                for knob in profile.strip {
                    let mapped = profile
                        .map
                        .values()
                        .any(|a| *a == Action::Value(Param::Knob(ch, *knob)));
                    assert!(mapped, "{} CH{ch} {knob:?} has no message", profile.model);
                }
                assert!(
                    profile
                        .map
                        .values()
                        .any(|a| *a == Action::Value(Param::Fader(ch))),
                    "{} CH{ch} fader",
                    profile.model
                );
            }
        }
    }

    #[test]
    fn a9_channel_knobs_match_rekordbox_numbers() {
        let a9 = find("DJM-A9").unwrap();
        assert_eq!(
            a9.action(Msg::Cc(80)),
            Some(Action::Value(Param::Knob(4, Knob::Trim)))
        );
        assert_eq!(
            a9.action(Msg::Cc(92)),
            Some(Action::Value(Param::Knob(4, Knob::Mid)))
        );
        assert_eq!(a9.action(Msg::Cc(20)), Some(Action::Value(Param::Fader(4))));
        assert_eq!(
            a9.action(Msg::Note(0x4a)),
            Some(Action::Select(Param::Input(1), 6))
        );
    }
}
