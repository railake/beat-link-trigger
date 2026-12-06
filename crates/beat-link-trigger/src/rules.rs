//! Native trigger rules.
//!
//! A trigger reads as a sentence: **when** a deck does something (its
//! [`TriggerEvent`]), **only if** some [`Condition`]s hold, **do** a list of
//! [`Action`]s. Everything here used to need hand-written expressions: firing on
//! beats or phrases, reacting to a newly loaded track, matching track metadata,
//! sending OSC, and controlling the players themselves (play, stop, sync, tempo
//! master, on air, My Settings). Expressions remain for anything these don't cover.
//!
//! Triggers saved before rules existed have one message kind and an Enabled mode;
//! [`normalize`] turns them into rules, and the trigger engine applies it to every
//! trigger it loads, so old files keep working unchanged.

use crate::config::{ClockStart, EnabledMode, MessageKind, PlayerChoice, TriggerConfig};
use beat_link::data::{BeatGrid, TrackMetadata};
use beat_link::packets::CdjStatus;
use rhai::Dynamic;
use serde::{Deserialize, Serialize};

/// How long a momentary event (a beat, a newly loaded track) holds MIDI notes and
/// controllers on before releasing them.
pub const PULSE_MS: u64 = 100;

/// Phrase lengths offered for [`TriggerEvent::EveryBars`].
pub const PHRASE_LENGTHS: [u8; 6] = [2, 4, 8, 16, 32, 64];

fn yes() -> bool {
    true
}

// ---------------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------------

/// What a trigger responds to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TriggerEvent {
    /// While the deck plays: starts when it starts, ends when it stops.
    #[default]
    Playing,
    /// While the deck's mixer channel is on the air.
    OnAir,
    /// While the deck is tempo master.
    TempoMaster,
    /// On every beat.
    Beat,
    /// On the first beat of every bar.
    Downbeat,
    /// On the first beat of every `n` bars, counted from the start of the track.
    EveryBars(u8),
    /// When the deck loads a different track.
    TrackLoaded,
}

impl TriggerEvent {
    /// The events offered in the picker, in order.
    pub const CHOICES: [TriggerEvent; 7] = [
        TriggerEvent::Playing,
        TriggerEvent::OnAir,
        TriggerEvent::TempoMaster,
        TriggerEvent::Beat,
        TriggerEvent::Downbeat,
        TriggerEvent::EveryBars(16),
        TriggerEvent::TrackLoaded,
    ];

    /// Events that last a while (they start, then end) rather than happen at an instant.
    pub fn is_state(self) -> bool {
        matches!(
            self,
            TriggerEvent::Playing | TriggerEvent::OnAir | TriggerEvent::TempoMaster
        )
    }

    /// Events driven by beat packets.
    pub fn uses_beats(self) -> bool {
        matches!(
            self,
            TriggerEvent::Beat | TriggerEvent::Downbeat | TriggerEvent::EveryBars(_)
        )
    }

    /// Whether two events are the same kind (ignoring the phrase length).
    pub fn same_kind(self, other: TriggerEvent) -> bool {
        std::mem::discriminant(&self) == std::mem::discriminant(&other)
    }

    /// The name shown in the event picker.
    pub fn label(self) -> String {
        match self {
            TriggerEvent::Playing => "Plays".into(),
            TriggerEvent::OnAir => "Goes ON AIR".into(),
            TriggerEvent::TempoMaster => "Takes MASTER".into(),
            TriggerEvent::Beat => "Every beat".into(),
            TriggerEvent::Downbeat => "Every bar".into(),
            TriggerEvent::EveryBars(n) => format!("Every {n} bars"),
            TriggerEvent::TrackLoaded => "Loads a track".into(),
        }
    }

    /// A short explanation for tooltips.
    pub fn help(self) -> &'static str {
        match self {
            TriggerEvent::Playing => "When the deck starts playing, and again when it stops.",
            TriggerEvent::OnAir => "When the channel goes ON AIR, and again when it goes off.",
            TriggerEvent::TempoMaster => {
                "When the deck takes MASTER, and again when another deck takes over."
            }
            TriggerEvent::Beat => "On every beat the deck plays.",
            TriggerEvent::Downbeat => "On the first beat of every bar.",
            TriggerEvent::EveryBars(_) => {
                "On the first beat of each phrase, counting bars from the start of the track."
            }
            TriggerEvent::TrackLoaded => "Once each time the deck loads a different track.",
        }
    }

    /// How the start of the event reads in a sentence ("starts playing").
    pub fn start_phrase(self) -> String {
        match self {
            TriggerEvent::Playing => "starts playing".into(),
            TriggerEvent::OnAir => "goes ON AIR".into(),
            TriggerEvent::TempoMaster => "takes MASTER".into(),
            TriggerEvent::Beat => "hits a beat".into(),
            TriggerEvent::Downbeat => "starts a new bar".into(),
            TriggerEvent::EveryBars(n) => format!("starts a new {n}-bar phrase"),
            TriggerEvent::TrackLoaded => "loads a track".into(),
        }
    }

    /// How the end of a lasting event reads ("stops playing").
    pub fn end_phrase(self) -> &'static str {
        match self {
            TriggerEvent::Playing => "stops playing",
            TriggerEvent::OnAir => "goes off air",
            TriggerEvent::TempoMaster => "loses MASTER",
            _ => "is released",
        }
    }

    /// Whether a beat should fire this event. `bar` is the bar the beat starts, when
    /// known (see [`bar_at_downbeat`]).
    pub fn fires_on_beat(self, beat_within_bar: u8, bar: Option<i64>) -> bool {
        match self {
            TriggerEvent::Beat => true,
            TriggerEvent::Downbeat => beat_within_bar == 1,
            TriggerEvent::EveryBars(n) => {
                beat_within_bar == 1 && bar.map(|b| is_phrase_start(b, n)).unwrap_or(false)
            }
            _ => false,
        }
    }
}

/// Whether bar number `bar` (counted from 1) starts a phrase of `length` bars.
pub fn is_phrase_start(bar: i64, length: u8) -> bool {
    bar >= 1 && (bar - 1) % i64::from(length.max(1)) == 0
}

/// The bar a downbeat starts, from the latest status of the player (which may still
/// describe the previous beat when the beat packet arrives) and its beat grid.
pub fn bar_at_downbeat(
    status_beat: i64,
    status_beat_within_bar: u8,
    grid: Option<&BeatGrid>,
) -> Option<i64> {
    if status_beat < 1 || !(1..=4).contains(&status_beat_within_bar) {
        return None;
    }
    let downbeat = status_beat + i64::from((5 - status_beat_within_bar) % 4);
    match grid.filter(|g| g.beat_count() > 0) {
        Some(g) => Some(g.bar_number(downbeat)),
        None => Some((downbeat - 1) / 4 + 1),
    }
}

/// When a one-off action happens during a lasting event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    /// When the event starts (or each time a momentary event fires).
    #[default]
    Start,
    /// When a lasting event ends.
    End,
}

// ---------------------------------------------------------------------------------
// Conditions
// ---------------------------------------------------------------------------------

/// A piece of track metadata a condition can look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TrackField {
    #[default]
    Title,
    Artist,
    Album,
    Genre,
    Key,
    Label,
    Comment,
}

impl TrackField {
    pub const ALL: [TrackField; 7] = [
        TrackField::Title,
        TrackField::Artist,
        TrackField::Album,
        TrackField::Genre,
        TrackField::Key,
        TrackField::Label,
        TrackField::Comment,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TrackField::Title => "Title",
            TrackField::Artist => "Artist",
            TrackField::Album => "Album",
            TrackField::Genre => "Genre",
            TrackField::Key => "Key",
            TrackField::Label => "Label",
            TrackField::Comment => "Comment",
        }
    }

    /// The field's value in some metadata.
    pub fn value(self, md: &TrackMetadata) -> String {
        let label = |o: &Option<beat_link::data::SearchableItem>| {
            o.as_ref().map(|i| i.label.clone()).unwrap_or_default()
        };
        match self {
            TrackField::Title => md.title.clone(),
            TrackField::Artist => label(&md.artist),
            TrackField::Album => label(&md.album),
            TrackField::Genre => label(&md.genre),
            TrackField::Key => label(&md.key),
            TrackField::Label => label(&md.label),
            TrackField::Comment => md.comment.clone(),
        }
    }
}

/// Something that must be true for a trigger to fire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "if", rename_all = "kebab-case")]
pub enum Condition {
    /// The deck's mixer channel is (or isn't) on the air.
    OnAir {
        #[serde(default = "yes")]
        is: bool,
    },
    /// The deck is (or isn't) tempo master.
    TempoMaster {
        #[serde(default = "yes")]
        is: bool,
    },
    /// The deck has (or hasn't) sync turned on.
    Synced {
        #[serde(default = "yes")]
        is: bool,
    },
    /// The deck is (or isn't) playing.
    Playing {
        #[serde(default = "yes")]
        is: bool,
    },
    /// The deck's effective tempo is within a range (inclusive).
    Tempo {
        #[serde(default)]
        min: f64,
        #[serde(default = "default_max_tempo")]
        max: f64,
    },
    /// A piece of the loaded track's metadata contains (or doesn't contain) some
    /// text, ignoring case.
    Track {
        #[serde(default)]
        field: TrackField,
        #[serde(default)]
        text: String,
        #[serde(default)]
        negate: bool,
    },
    /// The trigger's Enabled Filter expression returns true.
    Code,
}

fn default_max_tempo() -> f64 {
    200.0
}

/// What conditions are checked against: the watched deck at the moment of the event.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts<'a> {
    pub playing: bool,
    pub on_air: bool,
    pub master: bool,
    pub synced: bool,
    /// The effective tempo, when the deck knows it.
    pub tempo: Option<f64>,
    pub metadata: Option<&'a TrackMetadata>,
}

impl<'a> Facts<'a> {
    pub fn from_status(s: &CdjStatus, metadata: Option<&'a TrackMetadata>) -> Self {
        Facts {
            playing: s.is_playing(),
            on_air: s.is_on_air(),
            master: s.is_tempo_master(),
            synced: s.is_synced(),
            tempo: if s.has_bpm() {
                Some(s.effective_tempo())
            } else {
                None
            },
            metadata,
        }
    }
}

impl Condition {
    /// The conditions offered in the Add Condition menu, with their menu labels.
    pub fn menu() -> Vec<(&'static str, Condition)> {
        vec![
            ("It's ON AIR", Condition::OnAir { is: true }),
            ("It's MASTER", Condition::TempoMaster { is: true }),
            ("SYNC is on", Condition::Synced { is: true }),
            ("It's playing", Condition::Playing { is: true }),
            (
                "Tempo is between…",
                Condition::Tempo {
                    min: 120.0,
                    max: 130.0,
                },
            ),
            (
                "Title contains…",
                Condition::Track {
                    field: TrackField::Title,
                    text: String::new(),
                    negate: false,
                },
            ),
            (
                "Artist contains…",
                Condition::Track {
                    field: TrackField::Artist,
                    text: String::new(),
                    negate: false,
                },
            ),
            (
                "Genre contains…",
                Condition::Track {
                    field: TrackField::Genre,
                    text: String::new(),
                    negate: false,
                },
            ),
            (
                "Comment contains…",
                Condition::Track {
                    field: TrackField::Comment,
                    text: String::new(),
                    negate: false,
                },
            ),
        ]
    }

    /// Whether the condition holds. `code` runs the Enabled Filter expression.
    pub fn check(&self, facts: &Facts<'_>, code: &mut dyn FnMut() -> bool) -> bool {
        match self {
            Condition::OnAir { is } => facts.on_air == *is,
            Condition::TempoMaster { is } => facts.master == *is,
            Condition::Synced { is } => facts.synced == *is,
            Condition::Playing { is } => facts.playing == *is,
            Condition::Tempo { min, max } => {
                facts.tempo.map(|t| t >= *min && t <= *max).unwrap_or(false)
            }
            Condition::Track {
                field,
                text,
                negate,
            } => match facts.metadata {
                // Without metadata we can't tell either way, so the trigger waits.
                None => false,
                Some(md) => {
                    let needle = text.trim().to_lowercase();
                    let found =
                        needle.is_empty() || field.value(md).to_lowercase().contains(&needle);
                    found != *negate
                }
            },
            Condition::Code => code(),
        }
    }

    /// The condition as the end of a sentence ("it's on air").
    pub fn describe(&self) -> String {
        let is = |b: bool, yes: &str, no: &str| if b { yes.to_string() } else { no.to_string() };
        match self {
            Condition::OnAir { is: b } => is(*b, "it's ON AIR", "it's off air"),
            Condition::TempoMaster { is: b } => is(*b, "it's MASTER", "it isn't MASTER"),
            Condition::Synced { is: b } => is(*b, "SYNC is on", "SYNC is off"),
            Condition::Playing { is: b } => is(*b, "it's playing", "it's stopped"),
            Condition::Tempo { min, max } => format!(
                "the tempo is {} to {} BPM",
                trim_float(*min),
                trim_float(*max)
            ),
            Condition::Track {
                field,
                text,
                negate,
            } => {
                let verb = if *negate { "doesn't have" } else { "has" };
                format!(
                    "the {} {verb} “{}”",
                    field.label().to_lowercase(),
                    text.trim()
                )
            }
            Condition::Code => "your code says so".into(),
        }
    }
}

/// The first condition that doesn't hold, if any (conditions are checked in order,
/// so code only runs when everything before it passes).
pub fn first_failing<'c>(
    conditions: &'c [Condition],
    facts: &Facts<'_>,
    code: &mut dyn FnMut() -> bool,
) -> Option<&'c Condition> {
    conditions.iter().find(|c| !c.check(facts, code))
}

fn trim_float(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

// ---------------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------------

/// Which deck a deck action addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(from = "u8", into = "u8")]
pub enum DeckTarget {
    /// The deck that fired the trigger.
    #[default]
    Same,
    Player(u8),
}

impl From<u8> for DeckTarget {
    fn from(n: u8) -> Self {
        if n == 0 {
            DeckTarget::Same
        } else {
            DeckTarget::Player(n)
        }
    }
}

impl From<DeckTarget> for u8 {
    fn from(t: DeckTarget) -> u8 {
        match t {
            DeckTarget::Same => 0,
            DeckTarget::Player(n) => n,
        }
    }
}

impl DeckTarget {
    /// The deck to address, given the deck that fired the trigger.
    pub fn resolve(self, firing: Option<u8>) -> Option<u8> {
        match self {
            DeckTarget::Same => firing,
            DeckTarget::Player(n) => Some(n),
        }
    }

    pub fn describe(self) -> String {
        match self {
            DeckTarget::Same => "that deck".into(),
            DeckTarget::Player(n) => format!("Deck {n}"),
        }
    }
}

/// Something a trigger can ask a player to do over DJ Link.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum DeckCommand {
    /// Start playing (a mixer's fader start).
    #[default]
    Play,
    /// Stop playing (a mixer's fader start).
    Stop,
    SyncOn,
    SyncOff,
    BecomeMaster,
    OnAir,
    OffAir,
    /// Replace the player's My Settings with a named preset.
    LoadSettings(String),
}

impl DeckCommand {
    /// The commands offered in the picker (the preset name is chosen separately).
    pub fn choices() -> [DeckCommand; 8] {
        [
            DeckCommand::Play,
            DeckCommand::Stop,
            DeckCommand::SyncOn,
            DeckCommand::SyncOff,
            DeckCommand::BecomeMaster,
            DeckCommand::OnAir,
            DeckCommand::OffAir,
            DeckCommand::LoadSettings(String::new()),
        ]
    }

    pub fn label(&self) -> &'static str {
        match self {
            DeckCommand::Play => "Play",
            DeckCommand::Stop => "Cue / Pause",
            DeckCommand::SyncOn => "SYNC on",
            DeckCommand::SyncOff => "SYNC off",
            DeckCommand::BecomeMaster => "MASTER",
            DeckCommand::OnAir => "ON AIR",
            DeckCommand::OffAir => "Off air",
            DeckCommand::LoadSettings(_) => "Load My Settings",
        }
    }

    pub fn help(&self) -> &'static str {
        match self {
            DeckCommand::Play | DeckCommand::Stop => {
                "Works like a mixer's fader start, on players 1–4 that are cued or paused."
            }
            DeckCommand::SyncOn | DeckCommand::SyncOff => "Turns the player's SYNC button on or off.",
            DeckCommand::BecomeMaster => "Presses MASTER on that player so the others follow it.",
            DeckCommand::OnAir | DeckCommand::OffAir => {
                "Lights the player's ON AIR ring, for mixers that don't tell the players."
            }
            DeckCommand::LoadSettings(_) => {
                "Sends one of your My Settings presets (from Player Remote) to the player."
            }
        }
    }

    /// Whether two commands are the same kind (ignoring the preset name).
    pub fn same_kind(&self, other: &DeckCommand) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    fn describe(&self, deck: DeckTarget) -> String {
        let d = deck.describe();
        match self {
            DeckCommand::Play => format!("play {d}"),
            DeckCommand::Stop => format!("cue / pause {d}"),
            DeckCommand::SyncOn => format!("turn SYNC on for {d}"),
            DeckCommand::SyncOff => format!("turn SYNC off for {d}"),
            DeckCommand::BecomeMaster => format!("make {d} MASTER"),
            DeckCommand::OnAir => format!("put {d} ON AIR"),
            DeckCommand::OffAir => format!("take {d} off air"),
            DeckCommand::LoadSettings(p) if p.is_empty() => format!("load My Settings on {d}"),
            DeckCommand::LoadSettings(p) => format!("load “{p}” on {d}"),
        }
    }
}

/// Something a trigger does when it fires.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "kebab-case")]
pub enum Action {
    /// Note on when the trigger starts, note off when it ends.
    MidiNote {
        #[serde(default)]
        output: Option<String>,
        #[serde(default = "default_note")]
        note: u8,
        #[serde(default = "default_velocity")]
        velocity: u8,
        #[serde(default = "default_channel")]
        channel: u8,
    },
    /// Controller set to `on` when the trigger starts and `off` when it ends.
    MidiCc {
        #[serde(default)]
        output: Option<String>,
        #[serde(default = "default_note")]
        controller: u8,
        #[serde(default = "default_velocity")]
        on: u8,
        #[serde(default)]
        off: u8,
        #[serde(default = "default_channel")]
        channel: u8,
    },
    /// A program change (numbered 1-128 as devices show them).
    MidiProgram {
        #[serde(default)]
        output: Option<String>,
        #[serde(default = "default_program")]
        program: u8,
        #[serde(default = "default_channel")]
        channel: u8,
        #[serde(default)]
        when: Phase,
    },
    /// MIDI clock following the deck's tempo while the trigger is active.
    MidiClock {
        #[serde(default)]
        output: Option<String>,
        #[serde(default = "yes")]
        send_start: bool,
        #[serde(default)]
        start: ClockStart,
        #[serde(default = "yes")]
        send_stop: bool,
    },
    /// Ableton Link (through Carabiner) follows the deck while the trigger is active.
    LinkSync {
        #[serde(default = "yes")]
        bars: bool,
        #[serde(default)]
        transport: bool,
    },
    /// An OSC message; `address` and `args` may contain placeholders (see [`Vars`]).
    Osc {
        #[serde(default = "default_host")]
        host: String,
        #[serde(default = "default_osc_port")]
        port: u16,
        #[serde(default)]
        address: String,
        #[serde(default)]
        args: String,
        #[serde(default)]
        when: Phase,
    },
    /// Ask a player to do something.
    Deck {
        #[serde(default)]
        command: DeckCommand,
        #[serde(default)]
        deck: DeckTarget,
        #[serde(default)]
        when: Phase,
    },
    /// Start or stop recording the set.
    Recording {
        #[serde(default = "yes")]
        start: bool,
        #[serde(default)]
        when: Phase,
    },
}

fn default_note() -> u8 {
    60
}
fn default_velocity() -> u8 {
    127
}
fn default_channel() -> u8 {
    1
}
fn default_program() -> u8 {
    1
}
fn default_host() -> String {
    "127.0.0.1".into()
}
fn default_osc_port() -> u16 {
    9000
}

/// The groups of the Add Action menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionGroup {
    Midi,
    Network,
    Link,
    Decks,
    Set,
}

impl ActionGroup {
    pub fn label(self) -> &'static str {
        match self {
            ActionGroup::Decks => "Players",
            ActionGroup::Midi => "Lights",
            ActionGroup::Link => "Ableton Link",
            ActionGroup::Set => "Recording",
            ActionGroup::Network => "Advanced",
        }
    }
}

impl Action {
    /// The actions offered in the Add menu: group, label and a template. `output`
    /// is the MIDI connection new MIDI actions start with, and `lasting` whether the
    /// trigger's event lasts a while (which changes how a light reads).
    pub fn menu(output: Option<String>, lasting: bool) -> Vec<(ActionGroup, &'static str, Action)> {
        let o = || output.clone();
        let deck = |command: DeckCommand| Action::Deck {
            command,
            deck: DeckTarget::Same,
            when: Phase::Start,
        };
        vec![
            (ActionGroup::Decks, "Play", deck(DeckCommand::Play)),
            (ActionGroup::Decks, "Cue / Pause", deck(DeckCommand::Stop)),
            (ActionGroup::Decks, "SYNC on", deck(DeckCommand::SyncOn)),
            (ActionGroup::Decks, "SYNC off", deck(DeckCommand::SyncOff)),
            (ActionGroup::Decks, "MASTER", deck(DeckCommand::BecomeMaster)),
            (ActionGroup::Decks, "ON AIR", deck(DeckCommand::OnAir)),
            (ActionGroup::Decks, "Off air", deck(DeckCommand::OffAir)),
            (
                ActionGroup::Decks,
                "Load My Settings",
                deck(DeckCommand::LoadSettings(String::new())),
            ),
            (
                ActionGroup::Midi,
                if lasting {
                    "Hold a light on"
                } else {
                    "Flash a light"
                },
                Action::MidiNote {
                    output: o(),
                    note: 60,
                    velocity: 127,
                    channel: 1,
                },
            ),
            (
                ActionGroup::Midi,
                "Change pattern",
                Action::MidiProgram {
                    output: o(),
                    program: 1,
                    channel: 1,
                    when: Phase::Start,
                },
            ),
            (
                ActionGroup::Midi,
                "Send clock",
                Action::MidiClock {
                    output: o(),
                    send_start: true,
                    start: ClockStart::Start,
                    send_stop: true,
                },
            ),
            (
                ActionGroup::Link,
                "Follow with Link",
                Action::LinkSync {
                    bars: true,
                    transport: false,
                },
            ),
            (
                ActionGroup::Set,
                "Start recording",
                Action::Recording {
                    start: true,
                    when: Phase::Start,
                },
            ),
            (
                ActionGroup::Set,
                "Stop recording",
                Action::Recording {
                    start: false,
                    when: Phase::Start,
                },
            ),
            (
                ActionGroup::Network,
                "Send a knob / fader (CC)",
                Action::MidiCc {
                    output: o(),
                    controller: 1,
                    on: 127,
                    off: 0,
                    channel: 1,
                },
            ),
            (
                ActionGroup::Network,
                "Message another app",
                Action::Osc {
                    host: default_host(),
                    port: default_osc_port(),
                    address: "/blt/trigger".into(),
                    args: "{deck} {active}".into(),
                    when: Phase::Start,
                },
            ),
        ]
    }

    /// The action's name, for headings and messages.
    pub fn title(&self) -> &'static str {
        match self {
            Action::MidiNote { .. } => "Light",
            Action::MidiCc { .. } => "Controller",
            Action::MidiProgram { .. } => "Pattern change",
            Action::MidiClock { .. } => "MIDI clock",
            Action::LinkSync { .. } => "Ableton Link",
            Action::Osc { .. } => "Message to an app",
            Action::Deck { .. } => "Deck",
            Action::Recording { start: true, .. } => "Start recording",
            Action::Recording { start: false, .. } => "Stop recording",
        }
    }

    pub fn group(&self) -> ActionGroup {
        match self {
            Action::MidiNote { .. }
            | Action::MidiCc { .. }
            | Action::MidiProgram { .. }
            | Action::MidiClock { .. } => ActionGroup::Midi,
            Action::Osc { .. } => ActionGroup::Network,
            Action::LinkSync { .. } => ActionGroup::Link,
            Action::Deck { .. } => ActionGroup::Decks,
            Action::Recording { .. } => ActionGroup::Set,
        }
    }

    /// What the action does, as part of a sentence ("play Deck 2"). `lasting` is
    /// whether the trigger's event lasts a while.
    pub fn describe(&self, lasting: bool) -> String {
        match self {
            Action::MidiNote { .. } if lasting => "light up".into(),
            Action::MidiNote { .. } => "flash a light".into(),
            Action::MidiCc { controller, .. } => format!("send controller {controller}"),
            Action::MidiProgram { program, .. } => format!("switch to pattern {program}"),
            Action::MidiClock { .. } => "send MIDI clock".into(),
            Action::LinkSync { .. } => "keep Ableton Link in time".into(),
            Action::Osc { .. } => "message another app".into(),
            Action::Deck { command, deck, .. } => command.describe(*deck),
            Action::Recording { start: true, .. } => "start recording".into(),
            Action::Recording { start: false, .. } => "stop recording".into(),
        }
    }

    /// The MIDI output this action sends to, for MIDI actions.
    pub fn midi_output(&self) -> Option<&Option<String>> {
        match self {
            Action::MidiNote { output, .. }
            | Action::MidiCc { output, .. }
            | Action::MidiProgram { output, .. }
            | Action::MidiClock { output, .. } => Some(output),
            _ => None,
        }
    }

    /// Actions that keep running while a lasting event lasts (and so make no sense
    /// for momentary events or for watching each deck separately).
    pub fn is_continuous(&self) -> bool {
        matches!(self, Action::MidiClock { .. } | Action::LinkSync { .. })
    }

    /// When a one-off action happens, for the actions that have a choice.
    pub fn phase(&self) -> Option<Phase> {
        match self {
            Action::MidiProgram { when, .. }
            | Action::Osc { when, .. }
            | Action::Deck { when, .. }
            | Action::Recording { when, .. } => Some(*when),
            _ => None,
        }
    }

    pub fn set_phase(&mut self, phase: Phase) {
        if let Action::MidiProgram { when, .. }
        | Action::Osc { when, .. }
        | Action::Deck { when, .. }
        | Action::Recording { when, .. } = self
        {
            *when = phase;
        }
    }

    /// Whether two paired actions hold the same output, so an edit from one to the
    /// other needn't release and restart it: a note keeps sounding when only its
    /// velocity changes, and MIDI clock and Link keep running when only their options
    /// change (a Stop then Start would send the gear back to bar 1).
    pub fn holds_same(&self, other: &Action) -> bool {
        match (self, other) {
            (
                Action::MidiNote {
                    output: a,
                    note: n,
                    channel: c,
                    ..
                },
                Action::MidiNote {
                    output: b,
                    note: m,
                    channel: d,
                    ..
                },
            ) => a == b && n == m && c == d,
            (Action::MidiClock { output: a, .. }, Action::MidiClock { output: b, .. }) => a == b,
            (Action::LinkSync { transport: a, .. }, Action::LinkSync { transport: b, .. }) => {
                a == b
            }
            _ => self == other,
        }
    }

    /// Whether a one-off action runs at this edge. Paired actions (notes, controllers,
    /// clock, Link) run at both edges and answer true.
    pub fn runs_at(&self, activate: bool, momentary: bool) -> bool {
        match self.phase() {
            None => true,
            // Momentary events only have a start.
            Some(_) if momentary => activate,
            Some(Phase::Start) => activate,
            Some(Phase::End) => !activate,
        }
    }
}

/// MIDI bytes for a program change (`program` 1-128, `channel` 1-16).
pub fn program_change_bytes(program: u8, channel: u8) -> Result<Vec<u8>, String> {
    if !(1..=16).contains(&channel) {
        return Err(format!("MIDI channel must be 1-16, got {channel}"));
    }
    if !(1..=128).contains(&program) {
        return Err(format!("program must be 1-128, got {program}"));
    }
    Ok(vec![0xc0 | (channel - 1), program - 1])
}

// ---------------------------------------------------------------------------------
// Placeholders (OSC addresses and arguments)
// ---------------------------------------------------------------------------------

/// Values that can be put into OSC messages with `{name}` placeholders.
#[derive(Debug, Clone, Default)]
pub struct Vars {
    pub deck: Option<u8>,
    pub tempo: Option<f64>,
    pub beat: Option<i64>,
    pub beat_within_bar: Option<u8>,
    pub title: String,
    pub artist: String,
    pub trigger: String,
    /// True when the trigger is starting, false when it is ending.
    pub active: bool,
}

/// The placeholders [`render`] understands, with explanations for the editor.
pub const PLACEHOLDERS: &[(&str, &str)] = &[
    ("{deck}", "the deck number"),
    ("{bpm}", "the deck's tempo"),
    ("{beat}", "the beat number in the track"),
    ("{bar_beat}", "the beat within the bar (1-4)"),
    ("{title}", "the track title"),
    ("{artist}", "the track artist"),
    ("{trigger}", "this trigger's name"),
    ("{active}", "1 when starting, 0 when ending"),
];

/// Replace placeholders in a template. Unknown placeholders are left alone.
pub fn render(template: &str, v: &Vars) -> String {
    if !template.contains('{') {
        return template.to_string();
    }
    let opt = |o: Option<String>| o.unwrap_or_default();
    template
        .replace("{deck}", &opt(v.deck.map(|d| d.to_string())))
        .replace("{bpm}", &opt(v.tempo.map(|t| format!("{t:.1}"))))
        .replace("{beat}", &opt(v.beat.map(|b| b.to_string())))
        .replace("{bar_beat}", &opt(v.beat_within_bar.map(|b| b.to_string())))
        .replace("{title}", &v.title)
        .replace("{artist}", &v.artist)
        .replace("{trigger}", &v.trigger)
        .replace("{active}", if v.active { "1" } else { "0" })
}

/// Split OSC argument text into tokens, keeping "quoted text" together. Returns each
/// token and whether it was quoted.
fn tokenize(text: &str) -> Vec<(String, bool)> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '"' {
            chars.next();
            let mut s = String::new();
            for c in chars.by_ref() {
                if c == '"' {
                    break;
                }
                s.push(c);
            }
            tokens.push((s, true));
        } else {
            let mut s = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                s.push(c);
                chars.next();
            }
            tokens.push((s, false));
        }
    }
    tokens
}

/// OSC arguments from argument text: whole numbers become ints, decimals floats,
/// `true`/`false` booleans, and anything else (or anything in quotes) a string.
/// Placeholders are filled in per token, so `"{title}"` stays one argument.
pub fn osc_args(text: &str, v: &Vars) -> Vec<Dynamic> {
    tokenize(text)
        .into_iter()
        .map(|(token, quoted)| {
            let value = render(&token, v);
            if quoted {
                return Dynamic::from(value);
            }
            if let Ok(i) = value.parse::<i64>() {
                Dynamic::from(i)
            } else if let Ok(f) = value.parse::<f64>() {
                Dynamic::from(f)
            } else if value == "true" || value == "false" {
                Dynamic::from(value == "true")
            } else {
                Dynamic::from(value)
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------------
// Converting classic triggers
// ---------------------------------------------------------------------------------

/// The action equivalent to a classic trigger's message settings.
pub fn classic_action(c: &TriggerConfig) -> Option<Action> {
    let output = c.output.clone();
    match c.message {
        MessageKind::Note => Some(Action::MidiNote {
            output,
            note: c.note,
            velocity: 127,
            channel: c.channel,
        }),
        MessageKind::Cc => Some(Action::MidiCc {
            output,
            controller: c.note,
            on: 127,
            off: 0,
            channel: c.channel,
        }),
        MessageKind::Clock => Some(Action::MidiClock {
            output,
            send_start: c.send,
            start: c.start,
            send_stop: c.stop,
        }),
        MessageKind::Link => Some(Action::LinkSync {
            bars: c.bar,
            transport: c.start_stop,
        }),
        MessageKind::Custom => None,
    }
}

/// Turn a classic trigger (one message kind, an Enabled mode) into a rule: the
/// message becomes the first action, On-Air and Custom become conditions, and the
/// trigger is simply on (Always) or off (Never). Rules pass through unchanged.
pub fn normalize(mut c: TriggerConfig) -> TriggerConfig {
    match c.enabled {
        EnabledMode::OnAir => {
            c.conditions.insert(0, Condition::OnAir { is: true });
            c.enabled = EnabledMode::Always;
        }
        EnabledMode::Custom => {
            if !c.conditions.contains(&Condition::Code) {
                c.conditions.insert(0, Condition::Code);
            }
            c.enabled = EnabledMode::Always;
        }
        EnabledMode::Always | EnabledMode::Never => {}
    }
    if let Some(action) = classic_action(&c) {
        c.actions.insert(0, action);
    }
    c.message = MessageKind::Custom;
    c
}

/// Whether a trigger is switched on.
pub fn is_on(c: &TriggerConfig) -> bool {
    c.enabled != EnabledMode::Never
}

/// The classic Enabled mode a trigger amounts to, as the `trigger_enabled`
/// expression value: converted On-Air and Custom triggers still report those, and
/// a rule with other conditions reports Custom.
pub fn classic_enabled(c: &TriggerConfig) -> EnabledMode {
    match (c.enabled, c.conditions.as_slice()) {
        (EnabledMode::Never, _) | (_, []) => c.enabled,
        (_, [Condition::OnAir { is: true }]) => EnabledMode::OnAir,
        _ => EnabledMode::Custom,
    }
}

/// The first MIDI note or controller action, as the classic `trigger_output`,
/// `trigger_message`, `trigger_note` and `trigger_channel` expression values.
pub fn classic_view(c: &TriggerConfig) -> (Option<String>, &'static str, u8, u8) {
    for a in &c.actions {
        match a {
            Action::MidiNote {
                output,
                note,
                channel,
                ..
            } => return (output.clone(), "Note", *note, *channel),
            Action::MidiCc {
                output,
                controller,
                channel,
                ..
            } => return (output.clone(), "CC", *controller, *channel),
            Action::MidiClock { output, .. } => {
                return (output.clone(), "Clock", c.note, c.channel)
            }
            Action::LinkSync { .. } => return (None, "Link", c.note, c.channel),
            _ => {}
        }
    }
    (c.output.clone(), c.message.label(), c.note, c.channel)
}

/// The MIDI clock settings of a trigger, if it sends clock.
pub fn clock_action(c: &TriggerConfig) -> Option<&Action> {
    c.actions
        .iter()
        .find(|a| matches!(a, Action::MidiClock { .. }))
}

/// The Ableton Link settings (align bars, control transport) of a trigger, if it syncs Link.
pub fn link_action(c: &TriggerConfig) -> Option<(bool, bool)> {
    c.actions.iter().find_map(|a| match a {
        Action::LinkSync { bars, transport } => Some((*bars, *transport)),
        _ => None,
    })
}

// ---------------------------------------------------------------------------------
// Describing triggers
// ---------------------------------------------------------------------------------

/// The watched deck as a sentence subject ("the master deck"). Watching each deck
/// separately reads as "any deck" too: it is what people mean by it (see [`any_deck`]).
pub fn deck_phrase(p: PlayerChoice) -> String {
    match p {
        PlayerChoice::Any | PlayerChoice::Each => "any deck".into(),
        PlayerChoice::Master => "the master deck".into(),
        PlayerChoice::Player(n) => format!("Deck {n}"),
    }
}

/// How to watch "any deck" for a trigger with this event and these actions.
///
/// Usually each deck is watched on its own, so a deck starting while another plays
/// still counts, and "that deck" means the one that did it. Lights held on while
/// something lasts, MIDI clock and Link follow one deck at a time instead (each deck
/// switching the same light would cut it short), and so do beats (two decks' beats
/// would double up the flashes).
pub fn any_deck(event: TriggerEvent, actions: &[Action]) -> PlayerChoice {
    let holds = event.is_state() && actions.iter().any(|a| a.phase().is_none());
    if holds || event.uses_beats() {
        PlayerChoice::Any
    } else {
        PlayerChoice::Each
    }
}

/// The When part of a trigger as a short phrase ("Deck 2 starts playing").
pub fn when_text(c: &TriggerConfig) -> String {
    format!(
        "{} {}",
        capitalize(&deck_phrase(c.players)),
        c.event.start_phrase()
    )
}

/// The whole trigger in one or two sentences: "When Deck 1 stops playing: play
/// Deck 2." Actions that hold something on say how long for.
pub fn sentence(c: &TriggerConfig, has_code: bool) -> String {
    let lasting = c.event.is_state();
    let ifs = if c.conditions.is_empty() {
        String::new()
    } else {
        let conds: Vec<String> = c.conditions.iter().map(Condition::describe).collect();
        format!(", if {}", list(&conds))
    };
    let (mut starts, mut held, mut ends) = (Vec::new(), Vec::new(), Vec::new());
    for a in &c.actions {
        match a.phase() {
            Some(Phase::End) if lasting => ends.push(a.describe(lasting)),
            None if lasting => held.push(a.describe(lasting)),
            _ => starts.push(a.describe(lasting)),
        }
    }
    if has_code {
        starts.push("run your code".into());
    }
    if !held.is_empty() {
        starts.push(format!("{} until it {}", list(&held), c.event.end_phrase()));
    }
    let who = deck_phrase(c.players);
    let (begin, end) = (c.event.start_phrase(), c.event.end_phrase());
    match (starts.is_empty(), ends.is_empty()) {
        (true, true) => format!("When {who} {begin}: nothing yet."),
        (true, false) => format!("When {who} {end}{ifs}: {}.", list(&ends)),
        (false, true) => format!("When {who} {begin}{ifs}: {}.", list(&starts)),
        (false, false) => format!(
            "When {who} {begin}{ifs}: {}. When it {end}: {}.",
            list(&starts),
            list(&ends)
        ),
    }
}

/// Items joined as in a sentence: "a, b and c".
fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Problems with a trigger's settings that stop parts of it from working, in words
/// the user can act on.
pub fn problems(c: &TriggerConfig) -> Vec<String> {
    let mut out = Vec::new();
    for a in &c.actions {
        if a.is_continuous() && !c.event.is_state() {
            out.push(format!(
                "{} keeps going while something lasts, so it needs Plays, Goes ON AIR or Takes MASTER, not a moment like a beat.",
                a.title()
            ));
        } else if a.is_continuous() && c.players == PlayerChoice::Each {
            out.push(format!("{} can only follow one deck at a time.", a.title()));
        }
        if let Some(None) = a.midi_output() {
            out.push(format!(
                "{}: choose a MIDI connection to send to.",
                a.title()
            ));
        }
        match a {
            Action::Osc { address, .. } if !address.starts_with('/') => {
                out.push("Message addresses start with “/”.".into())
            }
            Action::Deck {
                command: DeckCommand::LoadSettings(p),
                ..
            } if p.is_empty() => out.push("Choose which My Settings preset to load.".into()),
            _ => {}
        }
    }
    let clocks = c
        .actions
        .iter()
        .filter(|a| matches!(a, Action::MidiClock { .. }))
        .count();
    if clocks > 1 {
        out.push("Only the first MIDI clock is sent.".into());
    }
    out
}

// ---------------------------------------------------------------------------------
// New triggers
// ---------------------------------------------------------------------------------

fn rule(
    players: PlayerChoice,
    event: TriggerEvent,
    conditions: Vec<Condition>,
    actions: Vec<Action>,
) -> TriggerConfig {
    TriggerConfig {
        players,
        event,
        conditions,
        actions,
        enabled: EnabledMode::Always,
        message: MessageKind::Custom,
        ..TriggerConfig::default()
    }
}

/// A new trigger of the user's own: switched on, waiting for any deck to start
/// playing, with nothing to do yet.
pub fn blank() -> TriggerConfig {
    rule(
        any_deck(TriggerEvent::Playing, &[]),
        TriggerEvent::Playing,
        vec![],
        vec![],
    )
}

/// A ready-made starting point for a trigger of the user's own. These cover jobs
/// the pads don't already do as one-tap features.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Starter {
    /// Hold a light while a deck is ON AIR.
    OnAirLight,
    /// React when a track loads.
    TrackLoaded,
    /// Fire only inside a tempo range.
    TempoWindow,
    /// Do something when a deck takes MASTER.
    TakeMaster,
    Blank,
}

impl Starter {
    pub const ALL: [Starter; 5] = [
        Starter::OnAirLight,
        Starter::TrackLoaded,
        Starter::TempoWindow,
        Starter::TakeMaster,
        Starter::Blank,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Starter::OnAirLight => "Hold a light while ON AIR",
            Starter::TrackLoaded => "When a track loads…",
            Starter::TempoWindow => "Only in a BPM range…",
            Starter::TakeMaster => "When a deck takes MASTER…",
            Starter::Blank => "Start from scratch",
        }
    }

    pub fn blurb(self) -> &'static str {
        match self {
            Starter::OnAirLight => "A light stays on for the deck that is ON AIR. Use MIDI Learn to pick it.",
            Starter::TrackLoaded => "Fire the moment a deck gets a new track — then choose what happens.",
            Starter::TempoWindow => "Starts from “any deck plays”, limited to a BPM window you set.",
            Starter::TakeMaster => "When someone presses MASTER — then choose what happens.",
            Starter::Blank => "Pick a deck, what it does, and what should happen.",
        }
    }

    /// The trigger this starter opens in the editor. `output` is the MIDI connection
    /// light actions begin with (our virtual source when it is there).
    pub fn build(self, output: Option<String>) -> TriggerConfig {
        let light = || Action::MidiNote {
            output: output.clone(),
            note: 60,
            velocity: 127,
            channel: 1,
        };
        match self {
            Starter::OnAirLight => {
                let mut c = rule(
                    any_deck(TriggerEvent::OnAir, &[light()]),
                    TriggerEvent::OnAir,
                    vec![],
                    vec![light()],
                );
                c.comment = "ON AIR light".into();
                c
            }
            Starter::TrackLoaded => {
                let mut c = rule(
                    any_deck(TriggerEvent::TrackLoaded, &[]),
                    TriggerEvent::TrackLoaded,
                    vec![],
                    vec![],
                );
                c.comment = "Track loaded".into();
                c
            }
            Starter::TempoWindow => {
                let mut c = rule(
                    any_deck(TriggerEvent::Playing, &[]),
                    TriggerEvent::Playing,
                    vec![Condition::Tempo {
                        min: 120.0,
                        max: 130.0,
                    }],
                    vec![],
                );
                c.comment = "Tempo window".into();
                c
            }
            Starter::TakeMaster => {
                let mut c = rule(
                    any_deck(TriggerEvent::TempoMaster, &[]),
                    TriggerEvent::TempoMaster,
                    vec![],
                    vec![],
                );
                c.comment = "Takes MASTER".into();
                c
            }
            Starter::Blank => blank(),
        }
    }
}

// ---------------------------------------------------------------------------------
// Carrying out deck actions
// ---------------------------------------------------------------------------------

impl crate::app::App {
    /// Carry out a deck action from a trigger, on a simulated deck or a real player,
    /// exactly as the Remote page would.
    pub fn deck_command(&self, deck: u8, command: &DeckCommand) -> Result<(), String> {
        use crate::remote::RemoteCommand;
        let remote = match command {
            DeckCommand::Play => RemoteCommand::Play(deck),
            DeckCommand::Stop => RemoteCommand::Stop(deck),
            DeckCommand::SyncOn => RemoteCommand::Sync(deck, true),
            DeckCommand::SyncOff => RemoteCommand::Sync(deck, false),
            DeckCommand::BecomeMaster => RemoteCommand::MakeMaster(deck),
            DeckCommand::OnAir => RemoteCommand::OnAir(deck, true),
            DeckCommand::OffAir => RemoteCommand::OnAir(deck, false),
            DeckCommand::LoadSettings(name) => {
                let settings = self
                    .settings
                    .read()
                    .player_presets
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("there is no player settings preset named “{name}”"))?;
                RemoteCommand::SendSettings {
                    deck,
                    preset: name.clone(),
                    settings,
                }
            }
        };
        self.remote(&remote).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beat_link::packets::{CdjStatusBuilder, TrackType};

    fn md(title: &str) -> TrackMetadata {
        TrackMetadata {
            title: title.into(),
            ..Default::default()
        }
    }

    #[test]
    fn classic_triggers_become_rules() {
        let classic = TriggerConfig {
            message: MessageKind::Cc,
            note: 7,
            channel: 3,
            output: Some("Out".into()),
            enabled: EnabledMode::OnAir,
            ..Default::default()
        };
        let r = normalize(classic);
        assert_eq!(r.message, MessageKind::Custom);
        assert_eq!(r.enabled, EnabledMode::Always);
        assert_eq!(r.conditions, vec![Condition::OnAir { is: true }]);
        assert_eq!(
            r.actions,
            vec![Action::MidiCc {
                output: Some("Out".into()),
                controller: 7,
                on: 127,
                off: 0,
                channel: 3
            }]
        );
        assert_eq!(normalize(r.clone()), r, "normalizing twice changes nothing");

        let custom = normalize(TriggerConfig {
            enabled: EnabledMode::Custom,
            message: MessageKind::Link,
            bar: false,
            start_stop: true,
            ..Default::default()
        });
        assert_eq!(custom.conditions, vec![Condition::Code]);
        assert_eq!(
            custom.actions,
            vec![Action::LinkSync {
                bars: false,
                transport: true
            }]
        );

        let off = normalize(TriggerConfig {
            enabled: EnabledMode::Never,
            message: MessageKind::Custom,
            ..Default::default()
        });
        assert!(!is_on(&off));
        assert!(off.actions.is_empty());
    }

    #[test]
    fn rules_round_trip_as_json() {
        let mut c = rule(
            PlayerChoice::Each,
            TriggerEvent::EveryBars(8),
            vec![
                Condition::Tempo {
                    min: 120.0,
                    max: 128.5,
                },
                Condition::Track {
                    field: TrackField::Genre,
                    text: "House".into(),
                    negate: true,
                },
                Condition::Code,
            ],
            vec![
                Action::Deck {
                    command: DeckCommand::LoadSettings("Booth".into()),
                    deck: DeckTarget::Player(3),
                    when: Phase::End,
                },
                Action::Osc {
                    host: "10.0.0.2".into(),
                    port: 8000,
                    address: "/go".into(),
                    args: "1".into(),
                    when: Phase::Start,
                },
            ],
        );
        c.comment = "x".into();
        let text = serde_json::to_string(&c).unwrap();
        assert!(text.contains("\"every-bars\":8"), "{text}");
        assert!(text.contains("\"players\":-2"), "{text}");
        assert!(text.contains("\"if\":\"tempo\""), "{text}");
        assert!(text.contains("\"do\":\"deck\""), "{text}");
        let back: TriggerConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn older_files_without_rules_still_load() {
        let c: TriggerConfig = serde_json::from_str(
            r#"{"comment":"old","message":"Note","note":40,"enabled":"On-Air"}"#,
        )
        .unwrap();
        assert_eq!(c.event, TriggerEvent::Playing);
        assert!(c.actions.is_empty() && c.conditions.is_empty());
        // Missing fields inside rules take their defaults.
        let a: Action = serde_json::from_str(r#"{"do":"midi-note"}"#).unwrap();
        assert_eq!(
            a,
            Action::MidiNote {
                output: None,
                note: 60,
                velocity: 127,
                channel: 1
            }
        );
    }

    #[test]
    fn conditions_check_the_deck_and_track() {
        let track = md("Opening Intro (Extended)");
        let facts = Facts {
            playing: true,
            on_air: false,
            master: true,
            synced: false,
            tempo: Some(124.0),
            metadata: Some(&track),
        };
        let mut never = || panic!("code should not run");
        assert!(!Condition::OnAir { is: true }.check(&facts, &mut never));
        assert!(Condition::OnAir { is: false }.check(&facts, &mut never));
        assert!(Condition::TempoMaster { is: true }.check(&facts, &mut never));
        assert!(Condition::Tempo {
            min: 120.0,
            max: 124.0
        }
        .check(&facts, &mut never));
        assert!(!Condition::Tempo {
            min: 125.0,
            max: 130.0
        }
        .check(&facts, &mut never));
        assert!(Condition::Track {
            field: TrackField::Title,
            text: "intro".into(),
            negate: false
        }
        .check(&facts, &mut never));
        assert!(!Condition::Track {
            field: TrackField::Title,
            text: "intro".into(),
            negate: true
        }
        .check(&facts, &mut never));
        let unknown = Facts {
            metadata: None,
            ..facts
        };
        assert!(
            !Condition::Track {
                field: TrackField::Title,
                text: "intro".into(),
                negate: true
            }
            .check(&unknown, &mut never),
            "unknown tracks never match"
        );
        let mut yes = || true;
        assert!(Condition::Code.check(&facts, &mut yes));
    }

    #[test]
    fn first_failing_stops_before_code() {
        let conditions = vec![Condition::OnAir { is: true }, Condition::Code];
        let facts = Facts::default();
        let mut ran = false;
        let failing = first_failing(&conditions, &facts, &mut || {
            ran = true;
            true
        });
        assert_eq!(failing, Some(&Condition::OnAir { is: true }));
        assert!(!ran);
    }

    #[test]
    fn facts_from_status() {
        let s = CdjStatusBuilder {
            device_number: 2,
            playing: true,
            on_air: true,
            master: true,
            bpm: 12800,
            track_type: TrackType::Rekordbox,
            rekordbox_id: 1,
            ..Default::default()
        }
        .build();
        let f = Facts::from_status(&s, None);
        assert!(f.playing && f.on_air && f.master && !f.synced);
        assert_eq!(f.tempo, Some(128.0));
    }

    #[test]
    fn beats_bars_and_phrases() {
        assert!(TriggerEvent::Beat.fires_on_beat(3, None));
        assert!(TriggerEvent::Downbeat.fires_on_beat(1, None));
        assert!(!TriggerEvent::Downbeat.fires_on_beat(2, Some(1)));
        assert!(TriggerEvent::EveryBars(8).fires_on_beat(1, Some(9)));
        assert!(!TriggerEvent::EveryBars(8).fires_on_beat(1, Some(8)));
        assert!(
            !TriggerEvent::EveryBars(8).fires_on_beat(1, None),
            "no bar number, no phrase"
        );
        assert!(!TriggerEvent::Playing.fires_on_beat(1, Some(1)));
        assert!(
            is_phrase_start(1, 16)
                && is_phrase_start(17, 16)
                && !is_phrase_start(16, 16)
                && !is_phrase_start(-1, 4)
        );
        // Status lagging one beat behind the downbeat packet (still on beat 4 of bar 2).
        assert_eq!(bar_at_downbeat(8, 4, None), Some(3));
        // Status already caught up with the downbeat.
        assert_eq!(bar_at_downbeat(9, 1, None), Some(3));
        assert_eq!(bar_at_downbeat(-1, 1, None), None);
        // With a grid whose first beat is the third of its bar.
        let grid = BeatGrid::new(
            vec![3, 4, 1, 2, 3, 4, 1],
            vec![12000; 7],
            (0..7).map(|i| i * 500).collect(),
        );
        assert_eq!(bar_at_downbeat(2, 4, Some(&grid)), Some(1));
        assert_eq!(bar_at_downbeat(7, 1, Some(&grid)), Some(2));
    }

    #[test]
    fn one_off_actions_follow_their_phase() {
        let start = Action::Deck {
            command: DeckCommand::Play,
            deck: DeckTarget::Same,
            when: Phase::Start,
        };
        let end = Action::Deck {
            command: DeckCommand::Stop,
            deck: DeckTarget::Same,
            when: Phase::End,
        };
        let note = Action::MidiNote {
            output: None,
            note: 1,
            velocity: 1,
            channel: 1,
        };
        assert!(start.runs_at(true, false) && !start.runs_at(false, false));
        assert!(!end.runs_at(true, false) && end.runs_at(false, false));
        assert!(
            end.runs_at(true, true) && !end.runs_at(false, true),
            "momentary events only start"
        );
        assert!(note.runs_at(true, false) && note.runs_at(false, false));
        assert_eq!(DeckTarget::Same.resolve(Some(3)), Some(3));
        assert_eq!(DeckTarget::Player(2).resolve(Some(3)), Some(2));
        assert_eq!(DeckTarget::Same.resolve(None), None);
    }

    #[test]
    fn program_change() {
        assert_eq!(program_change_bytes(1, 1).unwrap(), vec![0xc0, 0]);
        assert_eq!(program_change_bytes(128, 16).unwrap(), vec![0xcf, 127]);
        assert!(program_change_bytes(0, 1).is_err());
        assert!(program_change_bytes(1, 17).is_err());
    }

    #[test]
    fn osc_placeholders_and_types() {
        let v = Vars {
            deck: Some(2),
            tempo: Some(127.96),
            beat: Some(33),
            beat_within_bar: Some(1),
            title: "Big Room Track".into(),
            artist: "DJ".into(),
            trigger: "T".into(),
            active: true,
        };
        assert_eq!(render("/deck/{deck}/bpm", &v), "/deck/2/bpm");
        assert_eq!(render("{unknown} {bpm}", &v), "{unknown} 128.0");
        let args = osc_args(r#"{deck} {bpm} "{title}" {title} true "7" {active}"#, &v);
        assert_eq!(args.len(), 7);
        assert_eq!(args[0].as_int().unwrap(), 2);
        assert_eq!(args[1].as_float().unwrap(), 128.0);
        assert_eq!(args[2].clone().into_string().unwrap(), "Big Room Track");
        assert_eq!(
            args[3].clone().into_string().unwrap(),
            "Big Room Track",
            "placeholders fill in per token, so titles stay whole"
        );
        assert!(args[4].as_bool().unwrap());
        assert_eq!(
            args[5].clone().into_string().unwrap(),
            "7",
            "quoted numbers stay strings"
        );
        assert_eq!(args[6].as_int().unwrap(), 1);
    }

    #[test]
    fn descriptions_read_as_sentences() {
        let note = || Action::MidiNote {
            output: None,
            note: 60,
            velocity: 127,
            channel: 1,
        };
        let c = rule(
            PlayerChoice::Player(2),
            TriggerEvent::Playing,
            vec![Condition::OnAir { is: true }],
            vec![note()],
        );
        assert_eq!(
            sentence(&c, false),
            "When Deck 2 starts playing, if it's ON AIR: light up until it stops playing."
        );
        assert_eq!(when_text(&c), "Deck 2 starts playing");
        let chain = rule(
            PlayerChoice::Player(1),
            TriggerEvent::Playing,
            vec![],
            vec![Action::Deck {
                command: DeckCommand::Play,
                deck: DeckTarget::Player(2),
                when: Phase::End,
            }],
        );
        assert_eq!(
            sentence(&chain, false),
            "When Deck 1 stops playing: play Deck 2."
        );
        let both = rule(
            PlayerChoice::Each,
            TriggerEvent::Playing,
            vec![],
            vec![
                Action::Deck {
                    command: DeckCommand::OnAir,
                    deck: DeckTarget::Same,
                    when: Phase::Start,
                },
                Action::Deck {
                    command: DeckCommand::OffAir,
                    deck: DeckTarget::Same,
                    when: Phase::End,
                },
            ],
        );
        assert_eq!(
            sentence(&both, false),
            "When any deck starts playing: put that deck ON AIR. When it stops playing: take that deck off air."
        );
        let beats = rule(
            PlayerChoice::Master,
            TriggerEvent::Beat,
            vec![Condition::Tempo {
                min: 120.0,
                max: 128.5,
            }],
            vec![
                note(),
                Action::Recording {
                    start: true,
                    when: Phase::Start,
                },
            ],
        );
        assert_eq!(
            sentence(&beats, true),
            "When the master deck hits a beat, if the tempo is 120 to 128.5 BPM: flash a light, start recording and run your code."
        );
        assert_eq!(
            sentence(&blank(), false),
            "When any deck starts playing: nothing yet."
        );
    }

    #[test]
    fn any_deck_means_each_deck_unless_something_is_held() {
        let deck = Action::Deck {
            command: DeckCommand::BecomeMaster,
            deck: DeckTarget::Same,
            when: Phase::Start,
        };
        let note = Action::MidiNote {
            output: None,
            note: 60,
            velocity: 127,
            channel: 1,
        };
        assert_eq!(
            any_deck(TriggerEvent::Playing, std::slice::from_ref(&deck)),
            PlayerChoice::Each
        );
        assert_eq!(
            any_deck(TriggerEvent::TrackLoaded, std::slice::from_ref(&note)),
            PlayerChoice::Each,
            "pulses on each load"
        );
        assert_eq!(
            any_deck(TriggerEvent::Playing, &[deck.clone(), note]),
            PlayerChoice::Any,
            "a held light follows one deck"
        );
        assert_eq!(
            any_deck(TriggerEvent::Beat, &[deck]),
            PlayerChoice::Any,
            "beats follow one deck"
        );
        assert!(problems(&blank()).is_empty());
    }

    #[test]
    fn problems_explain_what_to_fix() {
        let c = rule(
            PlayerChoice::Each,
            TriggerEvent::Beat,
            vec![],
            vec![Action::MidiClock {
                output: None,
                send_start: true,
                start: ClockStart::Start,
                send_stop: true,
            }],
        );
        let p = problems(&c);
        assert!(
            p.iter().any(|m| m.contains("not a moment like a beat")),
            "{p:?}"
        );
        assert!(
            p.iter().any(|m| m.contains("choose a MIDI connection")),
            "{p:?}"
        );
    }

    #[test]
    fn starters_open_as_working_triggers() {
        for s in Starter::ALL {
            let c = s.build(Some("Out".into()));
            assert!(is_on(&c), "{s:?}");
            assert!(!c.uuid.starts_with("feature:"), "{s:?} is the user's own");
            match s {
                Starter::Blank | Starter::TrackLoaded | Starter::TempoWindow | Starter::TakeMaster => {
                    // These open the editor for the user to finish the “then”.
                    assert!(problems(&c).is_empty(), "{s:?}: {:?}", problems(&c));
                }
                Starter::OnAirLight => {
                    assert!(!c.actions.is_empty(), "{s:?}");
                    assert!(problems(&c).is_empty(), "{s:?}: {:?}", problems(&c));
                }
            }
        }
    }

    #[test]
    fn the_add_menu_offers_valid_actions() {
        for lasting in [false, true] {
            let menu = Action::menu(Some("Out".into()), lasting);
            assert!(menu.iter().any(|(g, _, _)| *g == ActionGroup::Decks));
            for (_, label, action) in menu {
                let event = if lasting {
                    TriggerEvent::Playing
                } else {
                    TriggerEvent::TrackLoaded
                };
                let c = rule(PlayerChoice::Player(1), event, vec![], vec![action.clone()]);
                let issues = problems(&c);
                let ok = issues.is_empty()
                    || (action.is_continuous() && !lasting)
                    || issues.iter().all(|i| i.contains("My Settings"));
                assert!(ok, "{label}: {issues:?}");
            }
        }
    }
}
