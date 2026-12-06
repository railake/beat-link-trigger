//! Ready-made features: the jobs people most often set triggers up for, offered as
//! switches with a plain option or two (which decks, which connection) instead of
//! rules to build.
//!
//! Each feature is made of ordinary triggers, so the engine, saved files and older
//! versions treat it like any other trigger. They are recognised by their uuids:
//! `feature:auto-master`, or `feature:on-air-lights:2` for features with a trigger
//! per deck. Switching a feature off keeps its triggers (switched off), so its
//! options are remembered.

use crate::config::{ClockStart, EnabledMode, MessageKind, PlayerChoice, TriggerConfig};
use crate::rules::{Action, Condition, DeckCommand, DeckTarget, Phase, TriggerEvent};

const PREFIX: &str = "feature:";

/// The decks the per-deck features cover: the four channels of a DJM.
pub const DECKS: [u8; 4] = [1, 2, 3, 4];

/// Phrase lengths offered for Phrase Flash, in bars.
pub const PHRASE_CHOICES: [u8; 3] = [8, 16, 32];

/// The MIDI notes the light features send (channel 1). Lighting and visuals software
/// learns them, so they only need to differ from one another.
const BEAT_NOTE: u8 = 36;
const BAR_NOTE: u8 = 37;
const PHRASE_NOTE: u8 = 38;
/// Deck 1's On Air light; the other decks follow on.
const ON_AIR_NOTE: u8 = 40;

/// The groups features are shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Decks,
    Lights,
    TempoAndRecording,
}

impl Section {
    pub const ALL: [Section; 3] = [Section::Decks, Section::Lights, Section::TempoAndRecording];

    pub fn title(self) -> &'static str {
        match self {
            Section::Decks => "Players",
            Section::Lights => "Lights",
            Section::TempoAndRecording => "Sync & Record",
        }
    }
}

/// A ready-made feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Feature {
    AutoMaster,
    AutoSync,
    AutoOnAir,
    PlayNext,
    BeatFlash,
    BarFlash,
    PhraseFlash,
    OnAirLights,
    MidiClock,
    AutoRecord,
}

/// Beat / bar / phrase light pads, shown as one control with a mode switch.
pub const PULSE_FEATURES: [Feature; 3] =
    [Feature::BeatFlash, Feature::BarFlash, Feature::PhraseFlash];

impl Feature {
    pub const ALL: [Feature; 10] = [
        Feature::AutoMaster,
        Feature::AutoSync,
        Feature::AutoOnAir,
        Feature::PlayNext,
        Feature::BeatFlash,
        Feature::BarFlash,
        Feature::PhraseFlash,
        Feature::OnAirLights,
        Feature::MidiClock,
        Feature::AutoRecord,
    ];

    /// Whether this feature is folded into the Beat Lights pad.
    pub fn is_pulse(self) -> bool {
        matches!(
            self,
            Feature::BeatFlash | Feature::BarFlash | Feature::PhraseFlash
        )
    }

    /// Short label inside the Beat Lights mode switch.
    pub fn pulse_mode_label(self) -> Option<&'static str> {
        match self {
            Feature::BeatFlash => Some("Beat"),
            Feature::BarFlash => Some("Bar"),
            Feature::PhraseFlash => Some("Phrase"),
            _ => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Feature::AutoMaster => "auto-master",
            Feature::AutoSync => "auto-sync",
            Feature::AutoOnAir => "auto-on-air",
            Feature::PlayNext => "play-next",
            Feature::BeatFlash => "beat-flash",
            Feature::BarFlash => "bar-flash",
            Feature::PhraseFlash => "phrase-flash",
            Feature::OnAirLights => "on-air-lights",
            Feature::MidiClock => "midi-clock",
            Feature::AutoRecord => "auto-record",
        }
    }

    pub fn section(self) -> Section {
        match self {
            Feature::AutoMaster | Feature::AutoSync | Feature::AutoOnAir | Feature::PlayNext => {
                Section::Decks
            }
            Feature::BeatFlash
            | Feature::BarFlash
            | Feature::PhraseFlash
            | Feature::OnAirLights => Section::Lights,
            Feature::MidiClock | Feature::AutoRecord => Section::TempoAndRecording,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Feature::AutoMaster => "MASTER on Play",
            Feature::AutoSync => "SYNC on Play",
            Feature::AutoOnAir => "ON AIR on Play",
            Feature::PlayNext => "Play Next",
            Feature::BeatFlash => "Beat",
            Feature::BarFlash => "Bar",
            Feature::PhraseFlash => "Phrase",
            Feature::OnAirLights => "Channel ON AIR",
            Feature::MidiClock => "Clock Out",
            Feature::AutoRecord => "Record on Air",
        }
    }

    /// What it does, in a sentence.
    pub fn blurb(self) -> &'static str {
        match self {
            Feature::AutoMaster => {
                "The deck you start takes MASTER, like pressing the MASTER button."
            }
            Feature::AutoSync => {
                "SYNC turns on as each deck starts — same idea as the SYNC button."
            }
            Feature::AutoOnAir => {
                "Lights each deck's ON AIR ring while it plays, when the mixer won't."
            }
            Feature::PlayNext => "When one deck stops, the next one starts. Cue it up first.",
            Feature::BeatFlash => "Flash a light on every beat of the MASTER deck.",
            Feature::BarFlash => "Flash a light on the first beat of every bar.",
            Feature::PhraseFlash => "Flash a light at the start of each phrase.",
            Feature::OnAirLights => "One light per channel, lit while that deck is ON AIR.",
            Feature::MidiClock => "Drum machines and effects follow the MASTER tempo.",
            Feature::AutoRecord => "Recording starts the first time music plays ON AIR.",
        }
    }

    /// Whether the feature sends to a MIDI connection.
    pub fn uses_midi(self) -> bool {
        matches!(self.section(), Section::Lights) || self == Feature::MidiClock
    }

    /// Whether the feature controls the players (and so needs to be able to).
    pub fn controls_decks(self) -> bool {
        self.section() == Section::Decks
    }

    /// The decks it has a trigger for, for features with one per deck.
    pub fn per_deck(self) -> bool {
        self == Feature::OnAirLights
    }

    /// The uuid of the feature's trigger (for `deck`, if it has one per deck).
    pub fn uuid(self, deck: Option<u8>) -> String {
        match deck {
            Some(d) => format!("{PREFIX}{}:{d}", self.key()),
            None => format!("{PREFIX}{}", self.key()),
        }
    }

    /// The uuids of all of its triggers.
    pub fn uuids(self) -> Vec<String> {
        if self.per_deck() {
            DECKS.iter().map(|d| self.uuid(Some(*d))).collect()
        } else {
            vec![self.uuid(None)]
        }
    }

    /// The feature (and deck) a trigger belongs to, if it is part of one.
    pub fn of(c: &TriggerConfig) -> Option<(Feature, Option<u8>)> {
        let rest = c.uuid.strip_prefix(PREFIX)?;
        let (key, deck) = match rest.split_once(':') {
            Some((k, d)) => (k, Some(d.parse::<u8>().ok()?)),
            None => (rest, None),
        };
        let feature = Feature::ALL.into_iter().find(|f| f.key() == key)?;
        (feature.per_deck() == deck.is_some()).then_some((feature, deck))
    }

    /// The MIDI note a light feature sends (for `deck`, for On Air Lights).
    pub fn note(self, deck: Option<u8>) -> Option<u8> {
        match self {
            Feature::BeatFlash => Some(BEAT_NOTE),
            Feature::BarFlash => Some(BAR_NOTE),
            Feature::PhraseFlash => Some(PHRASE_NOTE),
            Feature::OnAirLights => Some(ON_AIR_NOTE + deck.unwrap_or(1).saturating_sub(1)),
            _ => None,
        }
    }

    /// The feature's triggers, switched on, sending MIDI (if it does) to `output`.
    pub fn build(self, output: Option<String>) -> Vec<TriggerConfig> {
        if self.per_deck() {
            DECKS
                .iter()
                .map(|d| self.build_one(Some(*d), output.clone()))
                .collect()
        } else {
            vec![self.build_one(None, output)]
        }
    }

    fn build_one(self, deck: Option<u8>, output: Option<String>) -> TriggerConfig {
        let same = |command: DeckCommand, when: Phase| Action::Deck {
            command,
            deck: DeckTarget::Same,
            when,
        };
        let light = |note: u8| Action::MidiNote {
            output: output.clone(),
            note,
            velocity: 127,
            channel: 1,
        };
        let (players, event, conditions, actions) = match self {
            Feature::AutoMaster => (
                PlayerChoice::Each,
                TriggerEvent::Playing,
                vec![],
                vec![same(DeckCommand::BecomeMaster, Phase::Start)],
            ),
            Feature::AutoSync => (
                PlayerChoice::Each,
                TriggerEvent::Playing,
                vec![],
                vec![same(DeckCommand::SyncOn, Phase::Start)],
            ),
            Feature::AutoOnAir => (
                PlayerChoice::Each,
                TriggerEvent::Playing,
                vec![],
                vec![
                    same(DeckCommand::OnAir, Phase::Start),
                    same(DeckCommand::OffAir, Phase::End),
                ],
            ),
            Feature::PlayNext => (
                PlayerChoice::Player(1),
                TriggerEvent::Playing,
                vec![],
                vec![Action::Deck {
                    command: DeckCommand::Play,
                    deck: DeckTarget::Player(2),
                    when: Phase::End,
                }],
            ),
            Feature::BeatFlash => (
                PlayerChoice::Master,
                TriggerEvent::Beat,
                vec![],
                vec![light(BEAT_NOTE)],
            ),
            Feature::BarFlash => (
                PlayerChoice::Master,
                TriggerEvent::Downbeat,
                vec![],
                vec![light(BAR_NOTE)],
            ),
            Feature::PhraseFlash => (
                PlayerChoice::Master,
                TriggerEvent::EveryBars(16),
                vec![],
                vec![light(PHRASE_NOTE)],
            ),
            Feature::OnAirLights => {
                let d = deck.unwrap_or(1);
                // Lit for as long as the channel is on the air, playing or not.
                (
                    PlayerChoice::Player(d),
                    TriggerEvent::OnAir,
                    vec![],
                    vec![light(self.note(Some(d)).unwrap_or(ON_AIR_NOTE))],
                )
            }
            Feature::MidiClock => (
                PlayerChoice::Master,
                TriggerEvent::Playing,
                vec![],
                vec![Action::MidiClock {
                    output: output.clone(),
                    send_start: true,
                    start: ClockStart::Start,
                    send_stop: true,
                }],
            ),
            Feature::AutoRecord => (
                PlayerChoice::Any,
                TriggerEvent::Playing,
                vec![Condition::OnAir { is: true }],
                vec![Action::Recording {
                    start: true,
                    when: Phase::Start,
                }],
            ),
        };
        let comment = match deck {
            Some(d) => format!("{} (Deck {d})", self.title()),
            None => self.title().to_string(),
        };
        TriggerConfig {
            uuid: self.uuid(deck),
            comment,
            players,
            event,
            conditions,
            actions,
            enabled: EnabledMode::Always,
            message: MessageKind::Custom,
            ..TriggerConfig::default()
        }
    }
}

/// The MIDI connection to offer first: our own virtual source when it is there,
/// otherwise a port that reaches other software (the IAC Driver, loopMIDI, …).
/// Never a piece of hardware such as the mixer, which notes meant for lights could
/// change the settings of; for those the user chooses.
pub fn suggested_output(outputs: &[String]) -> Option<String> {
    if let Some(ours) = outputs
        .iter()
        .find(|o| o.as_str() == crate::outputs::VIRTUAL_OUTPUT_NAME)
    {
        return Some(ours.clone());
    }
    const SOFTWARE: [&str; 5] = ["iac", "bus", "loopmidi", "virtual", "rtpmidi"];
    outputs
        .iter()
        .find(|o| {
            let name = o.to_lowercase();
            SOFTWARE.iter().any(|s| name.contains(s))
        })
        .cloned()
}

/// Whether a trigger is part of a feature (rather than one of the user's own).
pub fn is_feature(c: &TriggerConfig) -> bool {
    Feature::of(c).is_some()
}

/// The MIDI connection a trigger's MIDI actions send to.
pub fn output(c: &TriggerConfig) -> Option<String> {
    c.actions
        .iter()
        .find_map(|a| a.midi_output().cloned().flatten())
}

/// Send all of a trigger's MIDI actions to `output`.
pub fn set_output(c: &mut TriggerConfig, to: Option<String>) {
    for a in &mut c.actions {
        if let Action::MidiNote { output, .. }
        | Action::MidiCc { output, .. }
        | Action::MidiProgram { output, .. }
        | Action::MidiClock { output, .. } = a
        {
            *output = to.clone();
        }
    }
}

/// Play Next's decks: the one that stops, and the one that starts.
pub fn play_next(c: &TriggerConfig) -> (u8, u8) {
    let from = match c.players {
        PlayerChoice::Player(n) => n,
        _ => 1,
    };
    let to = c
        .actions
        .iter()
        .find_map(|a| match a {
            Action::Deck {
                deck: DeckTarget::Player(n),
                ..
            } => Some(*n),
            _ => None,
        })
        .unwrap_or(if from == 2 { 1 } else { 2 });
    (from, to)
}

pub fn set_play_next(c: &mut TriggerConfig, from: u8, to: u8) {
    c.players = PlayerChoice::Player(from);
    c.actions = vec![Action::Deck {
        command: DeckCommand::Play,
        deck: DeckTarget::Player(to),
        when: Phase::End,
    }];
}

/// How many bars Phrase Flash waits between flashes.
pub fn phrase_bars(c: &TriggerConfig) -> u8 {
    match c.event {
        TriggerEvent::EveryBars(n) => n,
        _ => 16,
    }
}

pub fn set_phrase_bars(c: &mut TriggerConfig, bars: u8) {
    c.event = TriggerEvent::EveryBars(bars);
}

/// Whether MIDI Clock also starts and stops the gear with the music.
pub fn clock_transport(c: &TriggerConfig) -> bool {
    c.actions.iter().any(|a| {
        matches!(
            a,
            Action::MidiClock {
                send_start: true,
                ..
            }
        )
    })
}

pub fn set_clock_transport(c: &mut TriggerConfig, on: bool) {
    for a in &mut c.actions {
        if let Action::MidiClock {
            send_start,
            send_stop,
            ..
        } = a
        {
            *send_start = on;
            *send_stop = on;
        }
    }
}

/// Which Beat Lights mode is on among `on` (at most one should be). Prefer Beat,
/// then Bar, then Phrase when several were left on from older files.
pub fn active_pulse(on: &[Feature]) -> Option<Feature> {
    PULSE_FEATURES.into_iter().find(|f| on.contains(f))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules;

    #[test]
    fn every_feature_builds_working_triggers_it_recognises() {
        for f in Feature::ALL {
            let built = f.build(Some("Out".into()));
            assert_eq!(
                built.len(),
                if f.per_deck() { DECKS.len() } else { 1 },
                "{f:?}"
            );
            for c in &built {
                assert!(rules::is_on(c), "{f:?} starts switched on");
                assert!(
                    rules::problems(c).is_empty(),
                    "{f:?}: {:?}",
                    rules::problems(c)
                );
                let (found, deck) = Feature::of(c).expect("recognised");
                assert_eq!(found, f);
                assert_eq!(c.uuid, f.uuid(deck));
                assert!(f.uuids().contains(&c.uuid));
                assert_eq!(f.uses_midi(), output(c).is_some(), "{f:?}");
            }
        }
    }

    #[test]
    fn features_survive_saving() {
        for f in Feature::ALL {
            for c in f.build(None) {
                let json = serde_json::to_string(&c).unwrap();
                let back: TriggerConfig = serde_json::from_str(&json).unwrap();
                assert_eq!(Feature::of(&back), Feature::of(&c));
                assert_eq!(back.actions, c.actions);
            }
        }
    }

    #[test]
    fn other_triggers_are_not_features() {
        assert!(!is_feature(&TriggerConfig::default()));
        let mut c = TriggerConfig::default();
        for uuid in [
            "feature:",
            "feature:nonsense",
            "feature:auto-master:2",
            "feature:on-air-lights",
            "feature:on-air-lights:x",
        ] {
            c.uuid = uuid.into();
            assert!(Feature::of(&c).is_none(), "{uuid}");
        }
        assert_eq!(
            Feature::of(&TriggerConfig {
                uuid: "feature:on-air-lights:3".into(),
                ..TriggerConfig::default()
            }),
            Some((Feature::OnAirLights, Some(3)))
        );
    }

    #[test]
    fn lights_send_different_notes() {
        let mut notes: Vec<u8> = [Feature::BeatFlash, Feature::BarFlash, Feature::PhraseFlash]
            .iter()
            .filter_map(|f| f.note(None))
            .collect();
        notes.extend(
            DECKS
                .iter()
                .filter_map(|d| Feature::OnAirLights.note(Some(*d))),
        );
        let mut unique = notes.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), notes.len(), "{notes:?}");
    }

    #[test]
    fn on_air_lights_follow_the_channel_not_play_state() {
        for c in Feature::OnAirLights.build(None) {
            assert_eq!(c.event, TriggerEvent::OnAir);
            assert!(c.event.is_state());
            assert!(c.conditions.is_empty());
        }
    }

    #[test]
    fn hardware_is_never_suggested_for_lights() {
        let outputs = vec!["DJM-A9".to_string(), "IAC Driver Bus 1".to_string()];
        assert_eq!(
            suggested_output(&outputs).as_deref(),
            Some("IAC Driver Bus 1")
        );
        assert_eq!(suggested_output(&outputs[..1]), None);
        assert_eq!(suggested_output(&[]), None);
        let with_ours = vec![
            "DJM-A9".to_string(),
            crate::outputs::VIRTUAL_OUTPUT_NAME.to_string(),
            "IAC Driver Bus 1".to_string(),
        ];
        assert_eq!(
            suggested_output(&with_ours).as_deref(),
            Some(crate::outputs::VIRTUAL_OUTPUT_NAME)
        );
    }

    #[test]
    fn options_read_back_what_was_set() {
        let mut c = Feature::PlayNext.build(None).remove(0);
        assert_eq!(play_next(&c), (1, 2));
        set_play_next(&mut c, 3, 1);
        assert_eq!(play_next(&c), (3, 1));
        assert_eq!(rules::when_text(&c), "Deck 3 starts playing");

        let mut c = Feature::PhraseFlash.build(None).remove(0);
        assert_eq!(phrase_bars(&c), 16);
        set_phrase_bars(&mut c, 32);
        assert_eq!(phrase_bars(&c), 32);

        let mut c = Feature::MidiClock.build(Some("A".into())).remove(0);
        assert!(clock_transport(&c));
        set_clock_transport(&mut c, false);
        assert!(!clock_transport(&c));
        set_output(&mut c, Some("B".into()));
        assert_eq!(output(&c).as_deref(), Some("B"));
    }

    #[test]
    fn beat_lights_picks_one_mode() {
        assert_eq!(active_pulse(&[]), None);
        assert_eq!(active_pulse(&[Feature::BarFlash]), Some(Feature::BarFlash));
        assert_eq!(
            active_pulse(&[Feature::PhraseFlash, Feature::BeatFlash, Feature::BarFlash]),
            Some(Feature::BeatFlash),
            "Beat wins when several were left on"
        );
        for f in PULSE_FEATURES {
            assert!(f.is_pulse());
            assert_eq!(f.pulse_mode_label().is_some(), true);
        }
    }
}
