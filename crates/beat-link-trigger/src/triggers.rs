//! The trigger engine: the behavior behind each row of the Triggers page.
//! Port of `beat-link-trigger.triggers` (minus the Swing user interface), extended
//! with native rules (see [`crate::rules`]).
//!
//! A trigger watches a player (a specific one, the tempo master, the best match
//! among all players, or each player separately) for an event. Lasting events
//! (playing, on air, tempo master) *trip* the trigger while they last and the
//! trigger's conditions hold: it runs its actions and activation expression when
//! tripped and the matching deactivation when it stops being tripped. Momentary
//! events (beats, bars, phrases, a newly loaded track) *pulse* it: the actions run,
//! and notes and controllers are released [`PULSE_MS`] later.

use crate::carabiner::Carabiner;
use crate::config::{ClockStart, PlayerChoice, Settings, TriggerConfig};
use crate::expressions::{
    truthy, Compiled, Context, ExpressionEngine, StatusValue, Store, GLOBAL_EXPRESSIONS,
    TRIGGER_EXPRESSIONS,
};
use crate::outputs::{Outputs, PlayerCommand};
use crate::rules::{self, Action, DeckCommand, Facts, TriggerEvent, Vars, PULSE_MS};
use beat_link::metronome::{now_ms, Metronome};
use beat_link::packets::{Beat, CdjStatus, TrackSourceSlot, TrackType};
use beat_link::util::pitch_to_multiplier;
use beat_link::TrackData;
use crossbeam_channel::{RecvTimeoutError, Sender};
use parking_lot::{Mutex, RwLock};
use rhai::Dynamic;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

/// How long a track-load event waits for the new track's metadata before firing
/// without it.
const LOAD_WAIT: Duration = Duration::from_millis(2500);

/// Why a trigger is activating or deactivating, which decides what runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// The decks did something: every action runs.
    Live,
    /// The user edited, switched, removed or reloaded the trigger, its deck went
    /// away, or this is the first status the trigger has seen from a deck (going
    /// online mid-set, or a deck coming back): held outputs (notes, controllers,
    /// clock, Link) follow the new state, but one-off actions don't fire, because
    /// their moment didn't happen while we were watching.
    Edit,
    /// The Test buttons: everything runs except starting and stopping MIDI clock
    /// and Link transport.
    Test,
}

/// What the trigger engine needs to know about the world.
pub trait Environment: Send + Sync {
    /// Whether a device is on the network (or simulated).
    fn device_present(&self, number: u8) -> bool;
    /// Track data for the track loaded on a player.
    fn track_data(&self, player: u8) -> Option<Arc<TrackData>>;
    /// Interpolated playback position of a player.
    fn position_ms(&self, player: u8) -> Option<i64>;
    /// Whether a (possibly simulated) player is the tempo master.
    fn is_master(&self, player: u8) -> bool;
}

/// An environment with nothing in it (used before going online, and in tests).
pub struct EmptyEnvironment;

impl Environment for EmptyEnvironment {
    fn device_present(&self, _: u8) -> bool {
        false
    }
    fn track_data(&self, _: u8) -> Option<Arc<TrackData>> {
        None
    }
    fn position_ms(&self, _: u8) -> Option<i64> {
        None
    }
    fn is_master(&self, _: u8) -> bool {
        false
    }
}

struct ClockThread {
    running: Arc<AtomicBool>,
    metronome: Arc<Metronome>,
    thread: thread::JoinHandle<()>,
}

/// The state of one deck, for triggers that watch each deck separately.
struct Lane {
    tripped: bool,
    conditions_met: bool,
    status: Arc<CdjStatus>,
}

/// The track a deck has loaded, for track-load events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LoadedTrack {
    player: u8,
    slot: TrackSourceSlot,
    id: u32,
}

impl LoadedTrack {
    fn of(s: &CdjStatus) -> Option<Self> {
        if s.track_type == TrackType::NoTrack || s.track_source_slot == TrackSourceSlot::NoTrack {
            return None;
        }
        Some(LoadedTrack {
            player: s.track_source_player,
            slot: s.track_source_slot,
            id: s.rekordbox_id,
        })
    }

    /// Whether track data describes this track.
    fn described_by(&self, data: &TrackData) -> bool {
        match &data.reference {
            Some(r) => r.player == self.player && r.rekordbox_id == self.id,
            None => data.metadata.is_some(),
        }
    }
}

/// What a deck had loaded last time we looked, and whether a load is waiting for
/// its metadata.
struct LoadWatch {
    current: Option<LoadedTrack>,
    pending_since: Option<Instant>,
}

/// The deck an active (single-deck) trigger started for, and its latest status.
/// The end goes to the same deck as the start, even if the trigger has since
/// followed another deck (Any or Master).
#[derive(Clone)]
struct Firing {
    deck: Option<u8>,
    status: Option<Arc<CdjStatus>>,
}

/// The runtime state of a trigger.
#[derive(Default)]
pub struct TriggerState {
    pub playing: bool,
    pub on_air: bool,
    pub master: bool,
    pub tripped: bool,
    /// Score and device number of the best match, for Any Player triggers.
    pub last_match: Option<(i32, u8)>,
    pub status: Option<Arc<CdjStatus>>,
    /// Whether the conditions held at the last update (`None` until one arrives).
    pub conditions_met: Option<bool>,
    /// The first condition that didn't hold, described for the user.
    pub blocked_by: Option<String>,
    /// When the trigger last activated or pulsed, and for which deck.
    pub last_fired: Option<(Instant, Option<u8>)>,
    /// How many times it has activated or pulsed.
    pub fire_count: u64,
    /// The problem from the last time actions ran, if any did fail.
    pub last_error: Option<String>,
    lanes: BTreeMap<u8, Lane>,
    loads: HashMap<u8, LoadWatch>,
    /// Decks whose status the trigger has seen since it started watching. The first
    /// status from a deck is quiet (see [`Cause::Edit`]).
    seen: BTreeSet<u8>,
    firing: Option<Firing>,
    /// While a beat pulse's actions run: the beat number (estimated) and beat within
    /// bar of the beat packet, which OSC placeholders use instead of the status's
    /// (a status usually still describes the previous beat).
    pulse_beat: Option<(Option<i64>, u8)>,
    clock: Option<ClockThread>,
    compiled: HashMap<String, Compiled>,
    /// Compilation problems by expression kind.
    pub errors: BTreeMap<String, String>,
}

/// A trigger and its state.
pub struct Trigger {
    pub config: RwLock<TriggerConfig>,
    pub state: Mutex<TriggerState>,
    pub locals: Store,
    /// Held while deciding and carrying out a change (an edit, a status, a beat, a
    /// pulse ending), so an edit can't slip between deciding to send a note and
    /// sending it. Taken only at the engine's entry points, never nested.
    transition: Mutex<()>,
    /// Set (under `transition`) once the trigger is removed or replaced, so an event
    /// already holding a clone of it can't reactivate it after its cleanup ran.
    retired: AtomicBool,
}

/// A read-only view of a trigger for user interfaces.
#[derive(Debug, Clone)]
pub struct TriggerView {
    pub index: usize,
    pub config: TriggerConfig,
    pub playing: bool,
    pub on_air: bool,
    /// Switched on and its conditions hold.
    pub enabled: bool,
    pub tripped: bool,
    pub tracking: Option<u8>,
    pub status_summary: Option<String>,
    pub errors: BTreeMap<String, String>,
    /// The first condition that didn't hold, described for the user.
    pub blocked_by: Option<String>,
    /// When the trigger last activated or pulsed, and for which deck.
    pub last_fired: Option<(Instant, Option<u8>)>,
    pub fire_count: u64,
    /// The problem from the last time actions ran, if any did fail.
    pub last_error: Option<String>,
    /// The decks currently activating an Each Player trigger.
    pub active_decks: Vec<u8>,
}

type Job = Box<dyn FnOnce() + Send>;

/// Runs all the triggers.
pub struct TriggerEngine {
    me: Weak<TriggerEngine>,
    triggers: RwLock<Vec<Arc<Trigger>>>,
    pub expressions: Arc<ExpressionEngine>,
    pub outputs: Arc<Outputs>,
    carabiner: RwLock<Option<Arc<Carabiner>>>,
    environment: RwLock<Arc<dyn Environment>>,
    global_compiled: RwLock<HashMap<String, Compiled>>,
    /// Problems compiling global expressions.
    pub global_errors: RwLock<BTreeMap<String, String>>,
    /// How much the tempo must change (BPM) before a MIDI clock adjusts.
    pub midi_clock_sensitivity: Mutex<f64>,
    /// Releases pulses after [`PULSE_MS`] (started on first use).
    timer: Mutex<Option<Sender<(Instant, Job)>>>,
}

/// Whether a trigger is switched on and its conditions hold (`None`: not checked
/// yet, which only passes when there are no conditions).
fn is_enabled(config: &TriggerConfig, conditions_met: Option<bool>) -> bool {
    rules::is_on(config) && conditions_met.unwrap_or(config.conditions.is_empty())
}

/// Whether a lasting event is happening on a deck.
fn event_state(event: TriggerEvent, playing: bool, on_air: bool, master: bool) -> bool {
    match event {
        TriggerEvent::Playing => playing,
        TriggerEvent::OnAir => on_air,
        TriggerEvent::TempoMaster => master,
        _ => false,
    }
}

fn status_state(event: TriggerEvent, s: &CdjStatus) -> bool {
    event_state(event, s.is_playing(), s.is_on_air(), s.is_tempo_master())
}

/// Where a beat packet falls: the beat within bar it announces, and its beat number
/// in the track, estimated from the deck's latest status (which usually still
/// describes the previous beat) by how far the beat within bar has moved on.
pub(crate) fn beat_position(beat: &Beat, status: Option<&CdjStatus>) -> (Option<i64>, u8) {
    let bar_beat = beat.beat_within_bar();
    let number = status
        .filter(|s| (1..=4).contains(&s.beat_within_bar()) && (1..=4).contains(&bar_beat))
        .and_then(|s| {
            let lag = (i64::from(bar_beat) - i64::from(s.beat_within_bar())).rem_euclid(4);
            s.beat_number().map(|n| i64::from(n) + lag)
        });
    (number, bar_beat)
}

/// The trigger's name as users see it.
fn trigger_name(index: usize, config: &TriggerConfig) -> String {
    if config.comment.trim().is_empty() {
        format!("Trigger {}", index + 1)
    } else {
        config.comment.trim().to_string()
    }
}

/// Start the thread that runs jobs (pulse releases) at their due times.
fn spawn_timer() -> Sender<(Instant, Job)> {
    let (tx, rx) = crossbeam_channel::unbounded::<(Instant, Job)>();
    let spawned = thread::Builder::new()
        .name("Trigger pulse timer".into())
        .spawn(move || {
            let mut pending: Vec<(Instant, Job)> = Vec::new();
            loop {
                let received = match pending.iter().map(|(at, _)| *at).min() {
                    Some(at) => rx.recv_deadline(at),
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match received {
                    Ok(job) => pending.push(job),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        for (_, job) in pending.drain(..) {
                            job();
                        }
                        break;
                    }
                }
                let now = Instant::now();
                let (due, later): (Vec<_>, Vec<_>) =
                    pending.into_iter().partition(|(at, _)| *at <= now);
                pending = later;
                for (_, job) in due {
                    job();
                }
            }
        });
    if let Err(e) = spawned {
        log::error!("Unable to start the trigger pulse timer: {e}");
    }
    tx
}

impl TriggerEngine {
    pub fn new(expressions: Arc<ExpressionEngine>, outputs: Arc<Outputs>) -> Arc<Self> {
        Arc::new_cyclic(|me| TriggerEngine {
            me: me.clone(),
            triggers: RwLock::new(Vec::new()),
            expressions,
            outputs,
            carabiner: RwLock::new(None),
            environment: RwLock::new(Arc::new(EmptyEnvironment)),
            global_compiled: RwLock::new(HashMap::new()),
            global_errors: RwLock::new(BTreeMap::new()),
            midi_clock_sensitivity: Mutex::new(0.01),
            timer: Mutex::new(None),
        })
    }

    pub fn set_environment(&self, env: Arc<dyn Environment>) {
        *self.environment.write() = env;
    }

    pub fn set_carabiner(&self, carabiner: Option<Arc<Carabiner>>) {
        *self.carabiner.write() = carabiner;
    }

    fn env(&self) -> Arc<dyn Environment> {
        self.environment.read().clone()
    }

    fn sync_triggers(&self) -> Option<Arc<Carabiner>> {
        self.carabiner.read().clone().filter(|c| c.sync_triggers())
    }

    /// Run a job after a delay.
    fn schedule(&self, delay: Duration, job: Job) {
        let unsent = {
            let mut timer = self.timer.lock();
            let tx = timer.get_or_insert_with(spawn_timer);
            match tx.send((Instant::now() + delay, job)) {
                Ok(()) => None,
                Err(e) => {
                    *timer = None;
                    Some(e.into_inner().1)
                }
            }
        };
        // The timer thread is gone: run the job now rather than lose it, on a thread
        // of its own, because the caller may hold the trigger's transition lock.
        if let Some(job) = unsent {
            if let Err(e) = thread::Builder::new()
                .name("Trigger pulse release".into())
                .spawn(job)
            {
                log::error!("Unable to release a trigger pulse: {e}");
            }
        }
    }

    // ------------------------------------------------------------------ loading

    /// Replace all triggers and global expressions with those in `settings`,
    /// running shutdown expressions for the old ones and setup for the new ones.
    /// Classic triggers are converted to rules as they load.
    pub fn load(&self, settings: &Settings) {
        self.shutdown_all();
        self.compile_globals(settings);
        self.run_global("setup");
        let triggers: Vec<Arc<Trigger>> = settings
            .triggers
            .iter()
            .map(|c| self.build_trigger(rules::normalize(c.clone())))
            .collect();
        *self.triggers.write() = triggers.clone();
        for (i, t) in triggers.iter().enumerate() {
            self.run_trigger_expression(i, t, "setup", StatusValue::None);
        }
    }

    /// Compile the global expressions (and the shared functions) in `settings`,
    /// replacing the compiled ones and their errors.
    fn compile_globals(&self, settings: &Settings) {
        *self.global_errors.write() = BTreeMap::new();
        if let Err(e) = self
            .expressions
            .set_shared_functions(settings.global_expression("shared"))
        {
            log::error!("{e}");
            self.global_errors
                .write()
                .insert("shared".into(), e.message);
        }
        let mut compiled = HashMap::new();
        for (kind, title, _) in GLOBAL_EXPRESSIONS {
            if *kind == "shared" {
                continue;
            }
            match self
                .expressions
                .compile(settings.global_expression(kind), title)
            {
                Ok(Some(c)) => {
                    compiled.insert(kind.to_string(), c);
                }
                Ok(None) => {}
                Err(e) => {
                    log::error!("{e}");
                    self.global_errors
                        .write()
                        .insert(kind.to_string(), e.message);
                }
            }
        }
        *self.global_compiled.write() = compiled;
    }

    /// Follow an edit to the global expressions without reloading the triggers (so
    /// held outputs and expression state carry on): recompile them, re-run the setup
    /// expression after the shutdown one when setup changed, and recompile every
    /// trigger's expressions when the shared functions changed (they are built in).
    /// Show expressions use the shared functions too; their runners recompile those.
    pub fn update_globals(&self, old: &Settings, new: &Settings) {
        let changed = |kind: &str| old.global_expression(kind) != new.global_expression(kind);
        if changed("setup") {
            self.run_global("shutdown");
        }
        self.compile_globals(new);
        if changed("shared") {
            for t in self.triggers.read().clone() {
                let _turn = t.transition.lock();
                self.compile_trigger(&t);
            }
        }
        if changed("setup") {
            self.run_global("setup");
        }
    }

    /// A new trigger. It hasn't seen any deck yet, so decks already playing when it
    /// loads sync its held outputs, but don't fire its one-off actions.
    fn build_trigger(&self, config: TriggerConfig) -> Arc<Trigger> {
        let trigger = Arc::new(Trigger {
            config: RwLock::new(config),
            state: Mutex::new(TriggerState::default()),
            locals: Store::new(),
            transition: Mutex::new(()),
            retired: AtomicBool::new(false),
        });
        self.compile_trigger(&trigger);
        trigger
    }

    fn compile_trigger(&self, trigger: &Trigger) {
        let config = trigger.config.read().clone();
        let mut compiled = HashMap::new();
        let mut errors = BTreeMap::new();
        for (kind, title, _) in TRIGGER_EXPRESSIONS {
            let description = format!("Trigger \"{}\" {}", config.comment, title);
            match self
                .expressions
                .compile(config.expression(kind), &description)
            {
                Ok(Some(c)) => {
                    compiled.insert(kind.to_string(), c);
                }
                Ok(None) => {}
                Err(e) => {
                    log::error!("{e}");
                    errors.insert(kind.to_string(), e.message);
                }
            }
        }
        let mut state = trigger.state.lock();
        state.compiled = compiled;
        state.errors = errors;
    }

    /// Run every trigger's shutdown expression and the global shutdown.
    pub fn shutdown_all(&self) {
        let old: Vec<Arc<Trigger>> = std::mem::take(&mut *self.triggers.write());
        for (i, t) in old.iter().enumerate() {
            self.cleanup_trigger(i, t);
        }
        if !self.global_compiled.read().is_empty() {
            self.run_global("shutdown");
        }
        self.global_compiled.write().clear();
    }

    /// Deactivate everything a trigger has active (all its decks) and stop its clock,
    /// quietly (see [`Cause::Edit`]).
    fn release_all(&self, index: usize, t: &Arc<Trigger>) {
        let (firing, lanes) = {
            let mut s = t.state.lock();
            let lanes: Vec<Arc<CdjStatus>> = std::mem::take(&mut s.lanes)
                .into_values()
                .filter(|l| l.tripped)
                .map(|l| l.status)
                .collect();
            s.tripped = false;
            (s.firing.take(), lanes)
        };
        let config = t.config.read().clone();
        if config.players == PlayerChoice::Each {
            for status in lanes {
                let deck = Some(status.device_number());
                self.report_deactivation(index, t, &config, Some(status), deck, Cause::Edit, false);
            }
        } else if let Some(f) = firing {
            self.report_deactivation(index, t, &config, f.status, f.deck, Cause::Edit, false);
        }
        self.stop_clock(t);
    }

    fn cleanup_trigger(&self, index: usize, t: &Arc<Trigger>) {
        let _turn = t.transition.lock();
        t.retired.store(true, Ordering::SeqCst);
        self.release_all(index, t);
        self.run_trigger_expression(index, t, "shutdown", StatusValue::None);
    }

    /// Run a global expression (setup, online, offline, shutdown).
    pub fn run_global(&self, kind: &str) -> Option<Dynamic> {
        let compiled = self.global_compiled.read().get(kind).cloned()?;
        match self.expressions.run(&compiled, &Context::default()) {
            Ok(v) => Some(v),
            Err(e) => {
                log::error!("{e}");
                None
            }
        }
    }

    // ------------------------------------------------------------------ editing

    /// The number of triggers.
    pub fn len(&self) -> usize {
        self.triggers.read().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Configurations of all triggers (for saving).
    pub fn configs(&self) -> Vec<TriggerConfig> {
        self.triggers
            .read()
            .iter()
            .map(|t| t.config.read().clone())
            .collect()
    }

    /// Views of all triggers (for display).
    pub fn views(&self) -> Vec<TriggerView> {
        self.triggers
            .read()
            .iter()
            .enumerate()
            .map(|(index, t)| {
                let config = t.config.read().clone();
                let s = t.state.lock();
                TriggerView {
                    index,
                    enabled: is_enabled(&config, s.conditions_met),
                    playing: s.playing,
                    on_air: s.on_air,
                    tripped: s.tripped,
                    tracking: s.status.as_ref().map(|st| st.device_number()),
                    status_summary: s.status.as_ref().map(|st| describe_status(st)),
                    errors: s.errors.clone(),
                    blocked_by: s.blocked_by.clone(),
                    last_fired: s.last_fired,
                    fire_count: s.fire_count,
                    last_error: s.last_error.clone(),
                    active_decks: s
                        .lanes
                        .iter()
                        .filter(|(_, l)| l.tripped)
                        .map(|(n, _)| *n)
                        .collect(),
                    config,
                }
            })
            .collect()
    }

    /// Add a trigger at the end (running its setup expression).
    pub fn add(&self, config: TriggerConfig) -> usize {
        let t = self.build_trigger(rules::normalize(config));
        let index = {
            let mut triggers = self.triggers.write();
            triggers.push(t.clone());
            triggers.len() - 1
        };
        self.run_trigger_expression(index, &t, "setup", StatusValue::None);
        index
    }

    /// Remove a trigger, running its deactivation and shutdown as needed.
    pub fn remove(&self, index: usize) {
        let removed = {
            let mut triggers = self.triggers.write();
            if index < triggers.len() {
                Some(triggers.remove(index))
            } else {
                None
            }
        };
        if let Some(t) = removed {
            self.cleanup_trigger(index, &t);
        }
    }

    /// Move a trigger to another position in the list.
    pub fn move_to(&self, from: usize, to: usize) {
        let mut triggers = self.triggers.write();
        if from < triggers.len() && to < triggers.len() && from != to {
            let t = triggers.remove(from);
            triggers.insert(to, t);
        }
    }

    /// Replace a trigger's configuration. If expressions changed they are recompiled;
    /// a changed setup expression is re-run (after the shutdown expression). Edits
    /// are quiet: held outputs follow, but one-off actions don't fire (see [`Cause::Edit`]).
    pub fn update(&self, index: usize, config: TriggerConfig) {
        let config = rules::normalize(config);
        let Some(t) = self.triggers.read().get(index).cloned() else {
            return;
        };
        let _turn = t.transition.lock();
        if t.retired.load(Ordering::SeqCst) {
            return;
        }
        let old = t.config.read().clone();
        if old == config {
            return;
        }
        let watch_changed = old.players != config.players || old.event != config.event;
        let actions_changed = old.actions != config.actions;
        if watch_changed {
            // It watches something else now: release what it was doing with the old
            // settings (so the old note is the one turned off), and start afresh.
            self.release_all(index, &t);
            let mut s = t.state.lock();
            s.last_match = None;
            s.loads.clear();
            // Whatever the decks are doing now started before it was watching.
            s.seen.clear();
            if old.players != config.players {
                s.status = None;
                s.playing = false;
                s.on_air = false;
                s.master = false;
                s.conditions_met = None;
                s.blocked_by = None;
            }
        } else if actions_changed {
            // Only what it does changed: release the held outputs that changed.
            self.swap_actions(index, &t, &old, &config, false);
        }
        let setup_changed = old.expression("setup") != config.expression("setup");
        if setup_changed {
            self.run_trigger_expression(index, &t, "shutdown", StatusValue::None);
        }
        *t.config.write() = config.clone();
        if old.expressions != config.expressions {
            self.compile_trigger(&t);
        }
        if setup_changed {
            self.run_trigger_expression(index, &t, "setup", StatusValue::None);
        }
        if actions_changed && !watch_changed {
            self.swap_actions(index, &t, &old, &config, true);
        }
        // Check the (possibly new) conditions and switch against what we last saw.
        if config.players == PlayerChoice::Each {
            self.refresh_lanes(index, &t);
        } else {
            let status = t.state.lock().status.clone();
            match status {
                Some(st) => {
                    self.evaluate_into_state(index, &t, &st);
                }
                None => {
                    let mut s = t.state.lock();
                    s.conditions_met = None;
                    s.blocked_by = None;
                }
            }
            self.update_player_state(index, &t, None, Cause::Edit);
        }
    }

    /// While a trigger is active, swap the held outputs that an edit changed:
    /// release the old ones (`activate` false, before the new configuration is in
    /// place) or start the new ones (`activate` true, after). An output that is
    /// still held, just with other options, is left running (see [`Action::holds_same`]).
    fn swap_actions(
        &self,
        index: usize,
        t: &Arc<Trigger>,
        old: &TriggerConfig,
        new: &TriggerConfig,
        activate: bool,
    ) {
        let (from, to) = if activate { (new, old) } else { (old, new) };
        let changed: Vec<Action> = from
            .actions
            .iter()
            .filter(|a| a.phase().is_none() && !to.actions.iter().any(|b| a.holds_same(b)))
            .cloned()
            .collect();
        if changed.is_empty() {
            return;
        }
        let active: Vec<(Option<Arc<CdjStatus>>, Option<u8>)> = {
            let s = t.state.lock();
            if from.players == PlayerChoice::Each {
                s.lanes
                    .iter()
                    .filter(|(_, l)| l.tripped)
                    .map(|(n, l)| (Some(l.status.clone()), Some(*n)))
                    .collect()
            } else {
                s.firing
                    .iter()
                    .map(|f| (f.status.clone(), f.deck))
                    .collect()
            }
        };
        for (status, deck) in active {
            self.run_actions(
                index,
                t,
                from,
                &changed,
                status.as_ref(),
                deck,
                activate,
                Cause::Edit,
                false,
            );
        }
    }

    // ------------------------------------------------------------------ running expressions

    fn context_for(&self, index: usize, t: &Trigger, status: StatusValue) -> Context {
        let config = t.config.read().clone();
        let tripped = t.state.lock().tripped;
        let player = match &status {
            StatusValue::Cdj(s) => Some(s.device_number()),
            StatusValue::Beat(b) => Some(b.device_number()),
            _ => None,
        };
        let env = self.env();
        let (output, message, note, channel) = rules::classic_view(&config);
        let mut extra = BTreeMap::new();
        extra.insert("trigger_index".into(), Dynamic::from(index as i64 + 1));
        extra.insert(
            "trigger_comment".into(),
            Dynamic::from(config.comment.clone()),
        );
        extra.insert(
            "trigger_output".into(),
            Dynamic::from(output.unwrap_or_default()),
        );
        extra.insert("trigger_message".into(), Dynamic::from(message.to_string()));
        extra.insert("trigger_note".into(), Dynamic::from(i64::from(note)));
        extra.insert("trigger_channel".into(), Dynamic::from(i64::from(channel)));
        extra.insert(
            "trigger_enabled".into(),
            Dynamic::from(rules::classic_enabled(&config).label().to_string()),
        );
        extra.insert("trigger_active".into(), Dynamic::from(tripped));
        Context {
            track: player.and_then(|p| env.track_data(p)),
            position_ms: player.and_then(|p| env.position_ms(p)),
            status,
            locals: Some(t.locals.clone()),
            extra,
        }
    }

    fn run_trigger_expression(
        &self,
        index: usize,
        t: &Trigger,
        kind: &str,
        status: StatusValue,
    ) -> Option<Dynamic> {
        let compiled = t.state.lock().compiled.get(kind).cloned()?;
        let ctx = self.context_for(index, t, status);
        match self.expressions.run(&compiled, &ctx) {
            Ok(v) => Some(v),
            Err(e) => {
                log::error!("Problem running {e}");
                // Show it on the trigger (an Enabled Filter that fails just reads as
                // "disabled" otherwise), until the trigger next fires cleanly.
                t.state.lock().last_error = Some(format!("Problem running {e}"));
                None
            }
        }
    }

    /// Run an expression with a simulated status, as the editor's Simulate buttons do.
    /// Returns the expression's result, or an error message.
    pub fn simulate(
        &self,
        index: usize,
        kind: &str,
        status: StatusValue,
    ) -> Result<Dynamic, String> {
        let t = self
            .triggers
            .read()
            .get(index)
            .cloned()
            .ok_or("No such trigger")?;
        let compiled = t
            .state
            .lock()
            .compiled
            .get(kind)
            .cloned()
            .ok_or("No expression of that kind")?;
        let ctx = self.context_for(index, &t, status);
        self.expressions
            .run(&compiled, &ctx)
            .map_err(|e| e.to_string())
    }

    /// Run a trigger's actions as if it activated or deactivated, without involving
    /// Carabiner or MIDI clock (the Test buttons). Momentary triggers fire a pulse.
    pub fn simulate_message(&self, index: usize, activate: bool) {
        let Some(t) = self.triggers.read().get(index).cloned() else {
            return;
        };
        let _turn = t.transition.lock();
        if t.retired.load(Ordering::SeqCst) {
            return;
        }
        let config = t.config.read().clone();
        let status = t.state.lock().status.clone();
        let deck = self.firing_deck(config.players, status.as_deref());
        if !config.event.is_state() {
            if activate {
                self.pulse(index, &t, &config, status, deck, Cause::Test);
            }
        } else if activate {
            self.report_activation(index, &t, &config, status, deck, Cause::Test, false);
        } else {
            self.report_deactivation(index, &t, &config, status, deck, Cause::Test, false);
        }
    }

    // ------------------------------------------------------------------ conditions

    /// Check a trigger's conditions against a status: whether they hold, and if
    /// not, which one failed.
    fn evaluate(
        &self,
        index: usize,
        t: &Trigger,
        status: &Arc<CdjStatus>,
    ) -> (bool, Option<String>) {
        let conditions = t.config.read().conditions.clone();
        if conditions.is_empty() {
            return (true, None);
        }
        let track = self.env().track_data(status.device_number());
        let facts = Facts::from_status(status, track.as_ref().and_then(|d| d.metadata.as_ref()));
        let mut code = || {
            self.run_trigger_expression(index, t, "enabled", StatusValue::Cdj(status.clone()))
                .map(|v| truthy(&v))
                .unwrap_or(false)
        };
        match rules::first_failing(&conditions, &facts, &mut code) {
            None => (true, None),
            Some(c) => (false, Some(c.describe())),
        }
    }

    fn evaluate_into_state(&self, index: usize, t: &Trigger, status: &Arc<CdjStatus>) -> bool {
        let (met, blocked) = self.evaluate(index, t, status);
        let mut s = t.state.lock();
        s.conditions_met = Some(met);
        s.blocked_by = blocked;
        met
    }

    // ------------------------------------------------------------------ status handling

    fn is_better_match(&self, index: usize, t: &Trigger, status: &Arc<CdjStatus>) -> bool {
        let config = t.config.read().clone();
        let (met, blocked) = self.evaluate(index, t, status);
        let enable = rules::is_on(&config) && met;
        // For momentary events a playing deck is the active one.
        let active = if config.event.is_state() {
            status_state(config.event, status)
        } else {
            status.is_playing()
        };
        let this_device = status.device_number();
        let score =
            if enable { 1024 } else { 0 } + if active { 512 } else { 0 } - i32::from(this_device);
        let env = self.env();
        let mut s = t.state.lock();
        let (existing_score, existing_device) = match s.last_match {
            Some((sc, d)) => (sc, Some(d)),
            None => (-256, None),
        };
        let best = existing_device
            .map(|d| !env.device_present(d))
            .unwrap_or(false)
            || score >= existing_score;
        if best || Some(this_device) == existing_device {
            s.last_match = Some((score, this_device));
        }
        if best {
            s.conditions_met = Some(met);
            s.blocked_by = blocked;
        }
        best
    }

    /// Process a status packet from a player (the `status-listener`).
    pub fn handle_status(&self, status: &Arc<CdjStatus>) {
        let triggers = self.triggers.read().clone();
        for (index, t) in triggers.iter().enumerate() {
            let _turn = t.transition.lock();
            if t.retired.load(Ordering::SeqCst) {
                continue;
            }
            let (players, event) = {
                let c = t.config.read();
                (c.players, c.event)
            };
            if event == TriggerEvent::TrackLoaded {
                self.watch_loads(index, t, status, players);
            }
            let cause = self.cause_for(t, status.device_number());
            let matched = match players {
                PlayerChoice::Player(n) => n == status.device_number(),
                PlayerChoice::Master => status.is_tempo_master(),
                PlayerChoice::Any => self.is_better_match(index, t, status),
                PlayerChoice::Each => {
                    self.apply_lane(index, t, status, cause);
                    self.run_trigger_expression(
                        index,
                        t,
                        "tracked",
                        StatusValue::Cdj(status.clone()),
                    );
                    continue;
                }
            };
            if matched {
                if players != PlayerChoice::Any {
                    self.evaluate_into_state(index, t, status);
                }
                self.update_player_state(index, t, Some(status.clone()), cause);
            }
        }
    }

    /// Live, unless this is the first status the trigger has seen from the deck:
    /// whatever the deck is doing then started before we were watching.
    fn cause_for(&self, t: &Trigger, deck: u8) -> Cause {
        if t.state.lock().seen.insert(deck) {
            Cause::Edit
        } else {
            Cause::Live
        }
    }

    /// Track an Each Player trigger's state for one deck.
    fn apply_lane(&self, index: usize, t: &Arc<Trigger>, status: &Arc<CdjStatus>, cause: Cause) {
        let deck = status.device_number();
        let (met, blocked) = self.evaluate(index, t, status);
        let config = t.config.read().clone();
        let tripped = rules::is_on(&config) && met && status_state(config.event, status);
        let was = {
            let mut s = t.state.lock();
            let lane = s.lanes.entry(deck).or_insert_with(|| Lane {
                tripped: false,
                conditions_met: met,
                status: status.clone(),
            });
            let was = lane.tripped;
            lane.tripped = tripped;
            lane.conditions_met = met;
            lane.status = status.clone();
            let any_met = s.lanes.values().any(|l| l.conditions_met);
            s.conditions_met = Some(any_met);
            s.blocked_by = if any_met { None } else { blocked };
            s.playing = s.lanes.values().any(|l| l.status.is_playing());
            s.on_air = s.lanes.values().any(|l| l.status.is_on_air());
            s.master = s.lanes.values().any(|l| l.status.is_tempo_master());
            s.tripped = s.lanes.values().any(|l| l.tripped);
            s.status = Some(status.clone());
            was
        };
        if tripped != was {
            if tripped {
                self.report_activation(
                    index,
                    t,
                    &config,
                    Some(status.clone()),
                    Some(deck),
                    cause,
                    false,
                );
            } else {
                self.report_deactivation(
                    index,
                    t,
                    &config,
                    Some(status.clone()),
                    Some(deck),
                    cause,
                    false,
                );
            }
        }
    }

    /// Re-check every deck of an Each Player trigger after an edit.
    fn refresh_lanes(&self, index: usize, t: &Arc<Trigger>) {
        let statuses: Vec<Arc<CdjStatus>> = t
            .state
            .lock()
            .lanes
            .values()
            .map(|l| l.status.clone())
            .collect();
        for status in statuses {
            self.apply_lane(index, t, &status, Cause::Edit);
        }
    }

    /// Notice newly loaded tracks, firing once each has its metadata (or after
    /// [`LOAD_WAIT`] without it).
    fn watch_loads(
        &self,
        index: usize,
        t: &Arc<Trigger>,
        status: &Arc<CdjStatus>,
        players: PlayerChoice,
    ) {
        let deck = status.device_number();
        let relevant = match players {
            PlayerChoice::Player(n) => n == deck,
            PlayerChoice::Master => status.is_tempo_master(),
            PlayerChoice::Any | PlayerChoice::Each => true,
        };
        if !relevant {
            return;
        }
        let loaded = LoadedTrack::of(status);
        let described = loaded
            .zip(self.env().track_data(deck))
            .map(|(l, d)| l.described_by(&d))
            .unwrap_or(false);
        let fire = {
            let mut s = t.state.lock();
            let Some(watch) = s.loads.get_mut(&deck) else {
                // The first look at a deck just learns what it has loaded.
                s.loads.insert(
                    deck,
                    LoadWatch {
                        current: loaded,
                        pending_since: None,
                    },
                );
                return;
            };
            if watch.current != loaded {
                watch.current = loaded;
                watch.pending_since = loaded.map(|_| Instant::now());
            }
            match watch.pending_since {
                Some(since) if described || since.elapsed() >= LOAD_WAIT => {
                    watch.pending_since = None;
                    true
                }
                _ => false,
            }
        };
        if fire {
            let config = t.config.read().clone();
            let (met, blocked) = self.evaluate(index, t, status);
            if !met {
                t.state.lock().blocked_by = blocked;
            }
            if rules::is_on(&config) && met {
                self.pulse(
                    index,
                    t,
                    &config,
                    Some(status.clone()),
                    Some(deck),
                    Cause::Live,
                );
            }
        }
    }

    /// Process a beat packet (the `beat-listener`).
    pub fn handle_beat(&self, beat: &Arc<Beat>) {
        let triggers = self.triggers.read().clone();
        let env = self.env();
        let deck = beat.device_number();
        for (index, t) in triggers.iter().enumerate() {
            let _turn = t.transition.lock();
            if t.retired.load(Ordering::SeqCst) {
                continue;
            }
            let config = t.config.read().clone();
            let (last_match, tripped, conditions_met, tracked, lane) = {
                let s = t.state.lock();
                (
                    s.last_match,
                    s.tripped,
                    s.conditions_met,
                    s.status.clone(),
                    s.lanes
                        .get(&deck)
                        .map(|l| (l.conditions_met, l.status.clone())),
                )
            };
            let matched = match config.players {
                PlayerChoice::Player(n) => n == deck,
                PlayerChoice::Master => beat.tempo_master || env.is_master(deck),
                PlayerChoice::Any => last_match.map(|(_, d)| d) == Some(deck),
                PlayerChoice::Each => lane.is_some(),
            };
            if !matched {
                continue;
            }
            self.run_trigger_expression(index, t, "beat", StatusValue::Beat(beat.clone()));
            if tripped && config.players != PlayerChoice::Each {
                if let (Some((bars, _)), Some(c)) =
                    (rules::link_action(&config), self.sync_triggers())
                {
                    c.beat_at_time(
                        (beat.timestamp() / 1000) as i64,
                        if bars {
                            Some(beat.beat_within_bar())
                        } else {
                            None
                        },
                    );
                }
            }
            if !config.event.uses_beats() {
                continue;
            }
            let (met, status) = match lane {
                Some((met, status)) => (met, Some(status)),
                None => (
                    conditions_met.unwrap_or(config.conditions.is_empty()),
                    tracked.filter(|s| s.device_number() == deck),
                ),
            };
            if !rules::is_on(&config) || !met {
                continue;
            }
            let bar = if matches!(config.event, TriggerEvent::EveryBars(_))
                && beat.beat_within_bar() == 1
            {
                status.as_ref().and_then(|s| {
                    let grid = env.track_data(deck).and_then(|d| d.beat_grid.clone());
                    rules::bar_at_downbeat(
                        s.beat_number_or_negative(),
                        s.beat_within_bar(),
                        grid.as_deref(),
                    )
                })
            } else {
                None
            };
            if config.event.fires_on_beat(beat.beat_within_bar(), bar) {
                t.state.lock().pulse_beat = Some(beat_position(beat, status.as_deref()));
                self.pulse(index, t, &config, status, Some(deck), Cause::Live);
                t.state.lock().pulse_beat = None;
            }
        }
    }

    /// A device left the network: triggers tracking it stop playing (quietly, since
    /// actions can't reach a deck that has gone).
    pub fn device_lost(&self, number: u8) {
        let triggers = self.triggers.read().clone();
        for (index, t) in triggers.iter().enumerate() {
            let _turn = t.transition.lock();
            if t.retired.load(Ordering::SeqCst) {
                continue;
            }
            let lane = {
                let mut s = t.state.lock();
                s.loads.remove(&number);
                // When it comes back, it may already be playing: that's not news.
                s.seen.remove(&number);
                let lane = s.lanes.remove(&number);
                if lane.is_some() {
                    s.tripped = s.lanes.values().any(|l| l.tripped);
                    s.playing = s.lanes.values().any(|l| l.status.is_playing());
                }
                lane
            };
            if let Some(lane) = lane {
                if lane.tripped {
                    let config = t.config.read().clone();
                    self.report_deactivation(
                        index,
                        t,
                        &config,
                        Some(lane.status),
                        Some(number),
                        Cause::Edit,
                        false,
                    );
                }
                continue;
            }
            let tracking =
                t.state.lock().status.as_ref().map(|s| s.device_number()) == Some(number);
            if tracking {
                {
                    let mut s = t.state.lock();
                    s.status = None;
                    s.playing = false;
                    s.on_air = false;
                    s.master = false;
                    if s.last_match.map(|(_, d)| d) == Some(number) {
                        s.last_match = None;
                    }
                }
                self.update_player_state(index, t, None, Cause::Edit);
            }
        }
    }

    /// Record a status (if any) and activate or deactivate the trigger to match.
    /// With no status, re-evaluates what was last seen.
    fn update_player_state(
        &self,
        index: usize,
        t: &Arc<Trigger>,
        status: Option<Arc<CdjStatus>>,
        cause: Cause,
    ) {
        let config = t.config.read().clone();
        if config.players == PlayerChoice::Each {
            // Each deck is handled as its status arrives (see `apply_lane`).
            return;
        }
        let (started, ended, tripped, current_status) = {
            let mut s = t.state.lock();
            let old = s.tripped;
            if let Some(st) = &status {
                s.playing = st.is_playing();
                s.on_air = st.is_on_air();
                s.master = st.is_tempo_master();
                s.status = Some(st.clone());
                if let Some(f) = s
                    .firing
                    .as_mut()
                    .filter(|f| f.deck == Some(st.device_number()))
                {
                    f.status = Some(st.clone());
                }
            }
            s.tripped = event_state(config.event, s.playing, s.on_air, s.master)
                && is_enabled(&config, s.conditions_met);
            let current = s.status.clone();
            let started = (s.tripped && !old).then(|| Firing {
                deck: self.firing_deck(config.players, current.as_deref()),
                status: current.clone(),
            });
            if let Some(f) = &started {
                s.firing = Some(f.clone());
            }
            // The end goes to the deck it started for (Any and Master may have moved on).
            let ended = if old && !s.tripped {
                s.firing.take().or_else(|| {
                    Some(Firing {
                        deck: self.firing_deck(config.players, current.as_deref()),
                        status: current.clone(),
                    })
                })
            } else {
                None
            };
            (started, ended, s.tripped, current)
        };
        if let Some(f) = started {
            self.report_activation(index, t, &config, f.status, f.deck, cause, false);
        }
        if let Some(f) = ended {
            self.report_deactivation(index, t, &config, f.status, f.deck, cause, false);
        }
        if tripped && rules::link_action(&config).is_some() {
            if let (Some(c), Some(st)) = (self.sync_triggers(), current_status.as_ref()) {
                let tempo = self.sync_tempo(st);
                if Carabiner::valid_tempo(tempo) {
                    let _ = c.lock_tempo(tempo);
                } else {
                    c.unlock_tempo();
                }
            }
        }
        if tripped && rules::clock_action(&config).is_some() {
            self.start_clock(t);
        } else {
            self.stop_clock(t);
        }
        if let Some(st) = status {
            self.run_trigger_expression(index, t, "tracked", StatusValue::Cdj(st));
        }
    }

    /// The deck a trigger acts for: the one its status came from, or the one it watches.
    fn firing_deck(&self, players: PlayerChoice, status: Option<&CdjStatus>) -> Option<u8> {
        status.map(|s| s.device_number()).or(match players {
            PlayerChoice::Player(n) => Some(n),
            _ => None,
        })
    }

    /// The tempo used for Link and MIDI clock, honoring the `use_fixed_sync_bpm` global.
    fn sync_tempo(&self, status: &CdjStatus) -> f64 {
        let fixed = self.expressions.globals.get("use_fixed_sync_bpm");
        let fixed = fixed
            .as_float()
            .ok()
            .or_else(|| fixed.as_int().ok().map(|i| i as f64));
        match fixed {
            Some(bpm) => pitch_to_multiplier(status.pitch) * bpm,
            None => status.effective_tempo(),
        }
    }

    // ------------------------------------------------------------------ firing

    /// Fire a momentary event: activate now, release notes and controllers shortly.
    #[allow(clippy::too_many_arguments)]
    fn pulse(
        &self,
        index: usize,
        t: &Arc<Trigger>,
        config: &TriggerConfig,
        status: Option<Arc<CdjStatus>>,
        deck: Option<u8>,
        cause: Cause,
    ) {
        self.report_activation(index, t, config, status.clone(), deck, cause, true);
        // Strong references, so notes still get released if the trigger is deleted
        // (or the engine dropped) meanwhile, and the settings the pulse started with,
        // so an edit can't strand a note.
        let (t, config) = (t.clone(), config.clone());
        let beat = t.state.lock().pulse_beat;
        // Always there while a method runs (the engine lives in an Arc).
        let Some(engine) = self.me.upgrade() else {
            return;
        };
        self.schedule(
            Duration::from_millis(PULSE_MS),
            Box::new(move || engine.release_pulse(index, &t, &config, status, deck, cause, beat)),
        );
    }

    /// The second half of a pulse: release its notes and controllers, except those
    /// the trigger holds now (an edit made it lasting and it is active).
    #[allow(clippy::too_many_arguments)]
    fn release_pulse(
        &self,
        index: usize,
        t: &Arc<Trigger>,
        config: &TriggerConfig,
        status: Option<Arc<CdjStatus>>,
        deck: Option<u8>,
        cause: Cause,
        beat: Option<(Option<i64>, u8)>,
    ) {
        let _turn = t.transition.lock();
        let current = t.config.read().clone();
        let holding = {
            let s = t.state.lock();
            if current.players == PlayerChoice::Each {
                deck.and_then(|d| s.lanes.get(&d))
                    .map(|l| l.tripped)
                    .unwrap_or(false)
            } else {
                s.tripped
            }
        };
        let held = |a: &Action| {
            holding && a.phase().is_none() && current.actions.iter().any(|h| h.holds_same(a))
        };
        let actions: Vec<Action> = config
            .actions
            .iter()
            .filter(|a| !held(a))
            .cloned()
            .collect();
        let position = self.triggers.read().iter().position(|x| Arc::ptr_eq(x, t));
        t.state.lock().pulse_beat = beat;
        self.run_actions(
            position.unwrap_or(index),
            t,
            config,
            &actions,
            status.as_ref(),
            deck,
            false,
            cause,
            true,
        );
        t.state.lock().pulse_beat = None;
        // Unless it was removed in the meantime (its expressions have shut down).
        if let Some(i) = position {
            self.run_trigger_expression(
                i,
                t,
                "deactivation",
                status.map(StatusValue::Cdj).unwrap_or_default(),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn report_activation(
        &self,
        index: usize,
        t: &Arc<Trigger>,
        config: &TriggerConfig,
        status: Option<Arc<CdjStatus>>,
        deck: Option<u8>,
        cause: Cause,
        momentary: bool,
    ) {
        log::debug!(
            "Activating trigger {} for deck {:?} ({cause:?})",
            index + 1,
            deck
        );
        self.run_actions(
            index,
            t,
            config,
            &config.actions,
            status.as_ref(),
            deck,
            true,
            cause,
            momentary,
        );
        if cause != Cause::Edit {
            let mut s = t.state.lock();
            s.last_fired = Some((Instant::now(), deck));
            s.fire_count += 1;
        }
        let status = status.map(StatusValue::Cdj).unwrap_or_default();
        self.run_trigger_expression(index, t, "activation", status);
    }

    /// Deactivate with the given settings (which an edit may have just replaced).
    #[allow(clippy::too_many_arguments)]
    fn report_deactivation(
        &self,
        index: usize,
        t: &Arc<Trigger>,
        config: &TriggerConfig,
        status: Option<Arc<CdjStatus>>,
        deck: Option<u8>,
        cause: Cause,
        momentary: bool,
    ) {
        log::debug!(
            "Deactivating trigger {} for deck {:?} ({cause:?})",
            index + 1,
            deck
        );
        self.run_actions(
            index,
            t,
            config,
            &config.actions,
            status.as_ref(),
            deck,
            false,
            cause,
            momentary,
        );
        let status = status.map(StatusValue::Cdj).unwrap_or_default();
        self.run_trigger_expression(index, t, "deactivation", status);
    }

    /// The values available to OSC placeholders.
    fn vars(
        &self,
        index: usize,
        config: &TriggerConfig,
        status: Option<&Arc<CdjStatus>>,
        deck: Option<u8>,
        active: bool,
    ) -> Vars {
        let track = deck.and_then(|d| self.env().track_data(d));
        let md = track.as_ref().and_then(|d| d.metadata.as_ref());
        Vars {
            deck,
            tempo: status.filter(|s| s.has_bpm()).map(|s| s.effective_tempo()),
            beat: status.and_then(|s| s.beat_number()).map(i64::from),
            beat_within_bar: status.map(|s| s.beat_within_bar()),
            title: md.map(|m| m.title.clone()).unwrap_or_default(),
            artist: md.map(|m| m.artist_label().to_string()).unwrap_or_default(),
            trigger: trigger_name(index, config),
            active,
        }
    }

    /// Carry out some of a trigger's actions at one edge (activation or
    /// deactivation). `cause` decides which run (see [`Cause`]); `momentary` marks
    /// the two halves of a pulse.
    #[allow(clippy::too_many_arguments)]
    fn run_actions(
        &self,
        index: usize,
        t: &Trigger,
        config: &TriggerConfig,
        actions: &[Action],
        status: Option<&Arc<CdjStatus>>,
        deck: Option<u8>,
        activate: bool,
        cause: Cause,
        momentary: bool,
    ) {
        if actions.is_empty() {
            return;
        }
        let real = cause != Cause::Test;
        let midi = &self.outputs.midi;
        let mut problems = Vec::new();
        let mut ran = false;
        for action in actions {
            if !action.runs_at(activate, momentary)
                || (cause == Cause::Edit && action.phase().is_some())
            {
                continue;
            }
            if action.is_continuous() && (momentary || config.players == PlayerChoice::Each) {
                continue;
            }
            ran = true;
            let result = match action {
                Action::MidiNote {
                    output: Some(o),
                    note,
                    velocity,
                    channel,
                } => {
                    if activate {
                        midi.note_on(o, *note, *velocity, *channel)
                    } else {
                        midi.note_off(o, *note, *channel)
                    }
                }
                Action::MidiCc {
                    output: Some(o),
                    controller,
                    on,
                    off,
                    channel,
                } => midi.control(o, *controller, if activate { *on } else { *off }, *channel),
                Action::MidiProgram {
                    output: Some(o),
                    program,
                    channel,
                    ..
                } => rules::program_change_bytes(*program, *channel)
                    .and_then(|b| midi.send_raw(o, &b)),
                Action::MidiClock {
                    output: Some(o),
                    send_start,
                    start,
                    send_stop,
                } if real => match (activate, start) {
                    (true, _) if !send_start => Ok(()),
                    (true, ClockStart::Start) => midi.start(o),
                    (true, ClockStart::Continue) => midi.continue_(o),
                    (false, _) if *send_stop => midi.stop(o),
                    (false, _) => Ok(()),
                },
                Action::LinkSync { transport, .. } => {
                    if real {
                        if let Some(c) = self.sync_triggers() {
                            if activate {
                                if *transport {
                                    c.start_transport();
                                }
                            } else {
                                c.unlock_tempo();
                                if *transport {
                                    c.stop_transport();
                                }
                            }
                        }
                    }
                    Ok(())
                }
                Action::Osc {
                    host,
                    port,
                    address,
                    args,
                    ..
                } => {
                    let mut v = self.vars(index, config, status, deck, activate);
                    if let Some((number, bar_beat)) = t.state.lock().pulse_beat {
                        v.beat = number.or(v.beat);
                        v.beat_within_bar = Some(bar_beat);
                    }
                    self.outputs.osc.send(
                        host,
                        *port,
                        &rules::render(address, &v),
                        &rules::osc_args(args, &v),
                    )
                }
                // Not set up yet (the inspector says so): nothing to send.
                Action::Deck {
                    command: DeckCommand::LoadSettings(preset),
                    ..
                } if preset.is_empty() => Ok(()),
                Action::Deck {
                    command,
                    deck: target,
                    ..
                } => match target.resolve(deck) {
                    Some(d) => self
                        .outputs
                        .player_command(PlayerCommand::Deck(d, command.clone())),
                    None => {
                        Err("no deck has matched yet, so there is no “same deck” to control".into())
                    }
                },
                Action::Recording { start, .. } => self
                    .outputs
                    .player_command(PlayerCommand::Recording(*start)),
                // MIDI actions without an output, and clock from the Test buttons.
                _ => Ok(()),
            };
            if let Err(e) = result {
                log::error!("Trigger {} {}: {e}", index + 1, action.title());
                problems.push(format!("{}: {e}", action.title()));
            }
        }
        // A problem shows until the trigger next fires cleanly; releasing a pulse or
        // following an edit doesn't hide one.
        if !problems.is_empty() {
            t.state.lock().last_error = Some(problems.join("; "));
        } else if ran && activate && cause != Cause::Edit {
            t.state.lock().last_error = None;
        }
    }

    // ------------------------------------------------------------------ MIDI clock

    fn clock_tempo(&self, t: &Trigger) -> f64 {
        let status = t.state.lock().status.clone();
        let fixed = self.expressions.globals.get("use_fixed_sync_bpm");
        let fixed = fixed
            .as_float()
            .ok()
            .or_else(|| fixed.as_int().ok().map(|i| i as f64));
        let base = match status {
            Some(s) if s.has_bpm() => self.sync_tempo(&s),
            _ => fixed.unwrap_or(120.0),
        };
        base * 24.0
    }

    fn start_clock(&self, t: &Arc<Trigger>) {
        let tempo = self.clock_tempo(t);
        let sensitivity = *self.midi_clock_sensitivity.lock();
        let mut s = t.state.lock();
        if let Some(clock) = &s.clock {
            if !clock.thread.is_finished() {
                if (tempo - clock.metronome.tempo()).abs() > sensitivity {
                    clock.metronome.set_tempo(tempo);
                    clock.thread.thread().unpark();
                }
                return;
            }
        }
        let running = Arc::new(AtomicBool::new(true));
        let metronome = Arc::new(Metronome::new());
        metronome.set_tempo(tempo);
        let output = clock_output(&t.config.read());
        let outputs = self.outputs.clone();
        let (r, m) = (running.clone(), metronome.clone());
        let trigger = Arc::downgrade(t);
        let spawned = thread::Builder::new()
            .name("MIDI clock sender".into())
            .spawn(move || {
                log::info!("MIDI clock thread starting");
                let mut last_beat = None;
                while r.load(Ordering::SeqCst) {
                    let Some(t) = trigger.upgrade() else { break };
                    let output = clock_output(&t.config.read()).or_else(|| output.clone());
                    drop(t);
                    let snap = m.snapshot();
                    let beat = snap.beat();
                    if let Some(out) = &output {
                        if last_beat != Some(beat) {
                            if let Err(e) = outputs.midi.clock(out) {
                                log::debug!("MIDI clock send failed: {e}");
                            }
                            last_beat = Some(beat);
                        }
                    }
                    let sleep = snap.time_of_beat(beat + 1) - now_ms();
                    if sleep > 5.0 {
                        thread::park_timeout(Duration::from_secs_f64((sleep - 5.0) / 1000.0));
                    } else if sleep > 0.0 {
                        let target = Instant::now() + Duration::from_secs_f64(sleep / 1000.0);
                        while Instant::now() < target {
                            std::hint::spin_loop();
                        }
                    }
                }
                log::info!("MIDI clock thread ending");
            });
        match spawned {
            Ok(thread) => {
                s.clock = Some(ClockThread {
                    running,
                    metronome,
                    thread,
                })
            }
            Err(e) => log::error!("Unable to start the MIDI clock: {e}"),
        }
    }

    fn stop_clock(&self, t: &Trigger) {
        if let Some(clock) = t.state.lock().clock.take() {
            clock.running.store(false, Ordering::SeqCst);
            clock.thread.thread().unpark();
        }
    }

    /// Whether a trigger is currently sending MIDI clock.
    pub fn clock_running(&self, index: usize) -> bool {
        self.triggers
            .read()
            .get(index)
            .map(|t| {
                t.state
                    .lock()
                    .clock
                    .as_ref()
                    .map(|c| !c.thread.is_finished())
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    /// Mark every deck as already seen by every trigger, so tests see live behavior
    /// from the first status.
    #[cfg(test)]
    fn settled(&self) {
        for t in self.triggers.read().iter() {
            t.state.lock().seen = (1..=16).collect();
        }
    }

    /// Locals of a trigger (for inspection).
    pub fn locals(&self, index: usize) -> Option<Store> {
        self.triggers.read().get(index).map(|t| t.locals.clone())
    }
}

/// The output a trigger's MIDI clock goes to.
fn clock_output(config: &TriggerConfig) -> Option<String> {
    match rules::clock_action(config) {
        Some(Action::MidiClock { output, .. }) => output.clone(),
        _ => None,
    }
}

/// A one-line description of a player's status, like the label on each trigger.
pub fn describe_status(s: &CdjStatus) -> String {
    let bpm = if s.has_bpm() {
        format!("{:.1}", s.effective_tempo())
    } else {
        "--.-".into()
    };
    format!(
        "{}{}, Track #{}, {} BPM ({:+.2}%), beat {}",
        if s.is_playing() { "Playing" } else { "Stopped" },
        if s.is_tempo_master() { ", Master" } else { "" },
        s.track_number(),
        bpm,
        beat_link::util::pitch_to_percentage(s.pitch),
        s.beat_number_or_negative()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{EnabledMode, MessageKind};
    use crate::rules::{Condition, DeckCommand, DeckTarget, Phase, TrackField};
    use beat_link::data::{DataReference, TrackMetadata};
    use beat_link::packets::CdjStatusBuilder;
    use std::net::Ipv4Addr;

    #[derive(Default)]
    struct TestEnv {
        tracks: Mutex<HashMap<u8, Arc<TrackData>>>,
    }
    impl Environment for TestEnv {
        fn device_present(&self, n: u8) -> bool {
            (1..=4).contains(&n)
        }
        fn track_data(&self, p: u8) -> Option<Arc<TrackData>> {
            self.tracks.lock().get(&p).cloned()
        }
        fn position_ms(&self, _: u8) -> Option<i64> {
            None
        }
        fn is_master(&self, _: u8) -> bool {
            false
        }
    }

    fn engine() -> Arc<TriggerEngine> {
        engine_with(Arc::new(TestEnv::default()))
    }

    fn engine_with(env: Arc<TestEnv>) -> Arc<TriggerEngine> {
        let outputs = Arc::new(Outputs::new_for_tests());
        let e = TriggerEngine::new(Arc::new(ExpressionEngine::new(outputs.clone())), outputs);
        e.set_environment(env);
        e
    }

    /// Capture the deck and recording commands triggers send.
    fn capture_commands(e: &TriggerEngine) -> Arc<Mutex<Vec<PlayerCommand>>> {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let s = sent.clone();
        e.outputs.set_command_handler(move |c| {
            s.lock().push(c);
            Ok(())
        });
        sent
    }

    fn status(n: u8, playing: bool, on_air: bool, master: bool) -> Arc<CdjStatus> {
        status_at(n, playing, on_air, master, 1)
    }

    fn status_at(n: u8, playing: bool, on_air: bool, master: bool, beat: u32) -> Arc<CdjStatus> {
        Arc::new(
            CdjStatusBuilder {
                device_number: n,
                playing,
                on_air,
                master,
                bpm: 12000,
                track_type: TrackType::Rekordbox,
                track_source_player: n,
                track_source_slot: TrackSourceSlot::UsbSlot,
                rekordbox_id: 1,
                beat_number: Some(beat),
                beat_within_bar: ((beat.max(1) - 1) % 4 + 1) as u8,
                ..Default::default()
            }
            .build(),
        )
    }

    fn loaded(n: u8, id: u32) -> Arc<CdjStatus> {
        Arc::new(
            CdjStatusBuilder {
                device_number: n,
                track_type: TrackType::Rekordbox,
                track_source_player: n,
                track_source_slot: TrackSourceSlot::UsbSlot,
                rekordbox_id: id,
                bpm: 12000,
                ..Default::default()
            }
            .build(),
        )
    }

    fn beat(n: u8, beat_within_bar: u8, master: bool) -> Arc<Beat> {
        let bytes = Beat::build_bytes(n, "Test CDJ", 120.0, beat_within_bar, 0x100000);
        let mut b = Beat::parse(&bytes, Ipv4Addr::LOCALHOST).unwrap();
        b.tempo_master = master;
        Arc::new(b)
    }

    fn settings(triggers: Vec<TriggerConfig>) -> Settings {
        Settings {
            triggers,
            ..Default::default()
        }
    }

    /// Load triggers and skip their quiet period.
    fn load(e: &TriggerEngine, triggers: Vec<TriggerConfig>) {
        e.load(&settings(triggers));
        e.settled();
    }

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
            ..Default::default()
        }
    }

    fn note(n: u8) -> Action {
        Action::MidiNote {
            output: Some("Out".into()),
            note: n,
            velocity: 100,
            channel: 1,
        }
    }

    fn sent(e: &TriggerEngine) -> Vec<Vec<u8>> {
        e.outputs
            .midi
            .history()
            .into_iter()
            .map(|(_, b)| b)
            .collect()
    }

    // ---------------------------------------------------------- classic triggers

    #[test]
    fn note_trigger_activates_and_deactivates() {
        let e = engine();
        let t = TriggerConfig {
            players: PlayerChoice::Player(2),
            output: Some("Out".into()),
            note: 60,
            channel: 3,
            enabled: EnabledMode::Always,
            ..Default::default()
        };
        load(&e, vec![t]);
        e.handle_status(&status(1, true, true, false));
        assert!(
            e.outputs.midi.history().is_empty(),
            "other players are ignored"
        );
        e.handle_status(&status(2, true, true, false));
        e.handle_status(&status(2, true, true, false));
        e.handle_status(&status(2, false, true, false));
        let h: Vec<Vec<u8>> = e
            .outputs
            .midi
            .history()
            .into_iter()
            .map(|(_, b)| b)
            .collect();
        assert_eq!(h, vec![vec![0x92, 60, 127], vec![0x82, 60, 0]]);
    }

    #[test]
    fn on_air_and_never_modes() {
        let e = engine();
        let on_air = TriggerConfig {
            players: PlayerChoice::Player(1),
            output: Some("A".into()),
            enabled: EnabledMode::OnAir,
            message: MessageKind::Cc,
            note: 7,
            ..Default::default()
        };
        let never = TriggerConfig {
            players: PlayerChoice::Player(1),
            output: Some("B".into()),
            enabled: EnabledMode::Never,
            ..Default::default()
        };
        load(&e, vec![on_air, never]);
        e.handle_status(&status(1, true, false, false));
        assert!(e.outputs.midi.history().is_empty());
        e.handle_status(&status(1, true, true, false));
        let h = e.outputs.midi.history();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0], ("A".to_string(), vec![0xb0, 7, 127]));
        e.handle_status(&status(1, true, false, false));
        assert_eq!(
            e.outputs.midi.history()[1],
            ("A".to_string(), vec![0xb0, 7, 0])
        );
    }

    #[test]
    fn master_player_choice() {
        let e = engine();
        let t = TriggerConfig {
            players: PlayerChoice::Master,
            output: Some("M".into()),
            enabled: EnabledMode::Always,
            ..Default::default()
        };
        load(&e, vec![t]);
        e.handle_status(&status(1, true, true, false));
        assert!(e.outputs.midi.history().is_empty());
        e.handle_status(&status(3, true, true, true));
        assert_eq!(e.outputs.midi.history().len(), 1);
        assert_eq!(e.views()[0].tracking, Some(3));
    }

    #[test]
    fn any_player_prefers_enabled_and_playing() {
        let e = engine();
        let t = TriggerConfig {
            players: PlayerChoice::Any,
            output: Some("X".into()),
            enabled: EnabledMode::OnAir,
            ..Default::default()
        };
        load(&e, vec![t]);
        // Player 1 is stopped and off air; player 2 is playing on air: 2 wins.
        e.handle_status(&status(1, false, false, false));
        e.handle_status(&status(2, true, true, false));
        assert_eq!(e.views()[0].tracking, Some(2));
        assert!(e.views()[0].tripped);
        // A worse match from player 1 does not steal tracking.
        e.handle_status(&status(1, false, false, false));
        assert_eq!(e.views()[0].tracking, Some(2));
        assert!(e.views()[0].tripped);
    }

    #[test]
    fn custom_enabled_and_expressions() {
        let e = engine();
        let mut t = TriggerConfig {
            players: PlayerChoice::Player(1),
            enabled: EnabledMode::Custom,
            ..Default::default()
        };
        t.expressions
            .insert("setup".into(), "locals[\"activations\"] = 0;".into());
        t.expressions.insert(
            "enabled".into(),
            "effective_tempo > 110.0 && beat_number > 0".into(),
        );
        t.expressions.insert(
            "activation".into(),
            "locals.increment(\"activations\"); globals[\"last\"] = trigger_comment;".into(),
        );
        t.expressions.insert(
            "tracked".into(),
            "locals[\"active\"] = trigger_active;".into(),
        );
        t.comment = "custom".into();
        load(&e, vec![t]);
        e.handle_status(&status(1, true, false, false));
        let locals = e.locals(0).unwrap();
        assert_eq!(locals.get("activations").as_int().unwrap(), 1);
        assert!(locals.get("active").as_bool().unwrap());
        assert_eq!(e.expressions.globals.get("last").to_string(), "custom");
    }

    #[test]
    fn device_lost_deactivates() {
        let e = engine();
        let t = TriggerConfig {
            players: PlayerChoice::Player(4),
            output: Some("O".into()),
            enabled: EnabledMode::Always,
            ..Default::default()
        };
        load(&e, vec![t]);
        e.handle_status(&status(4, true, true, false));
        e.device_lost(4);
        let h = e.outputs.midi.history();
        assert_eq!(h.len(), 2);
        assert_eq!(h[1].1[0], 0x80);
        assert!(!e.views()[0].tripped);
    }

    #[test]
    fn clock_trigger_sends_start_clock_and_stop() {
        let e = engine();
        let t = TriggerConfig {
            players: PlayerChoice::Player(1),
            output: Some("C".into()),
            enabled: EnabledMode::Always,
            message: MessageKind::Clock,
            ..Default::default()
        };
        load(&e, vec![t]);
        e.handle_status(&status(1, true, true, false));
        assert!(e.clock_running(0));
        thread::sleep(Duration::from_millis(120));
        e.handle_status(&status(1, false, true, false));
        thread::sleep(Duration::from_millis(30));
        let h: Vec<u8> = e
            .outputs
            .midi
            .history()
            .into_iter()
            .map(|(_, b)| b[0])
            .collect();
        assert_eq!(h[0], 0xfa, "start first");
        assert_eq!(*h.last().unwrap(), 0xfc, "stop last");
        let clocks = h.iter().filter(|b| **b == 0xf8).count();
        // 120 BPM * 24 = 48 pulses per second, so ~5 in 120ms.
        assert!((3..=9).contains(&clocks), "got {clocks} clock pulses");
        assert!(!e.clock_running(0));
    }

    #[test]
    fn update_recompiles_and_reports_errors() {
        let e = engine();
        load(&e, vec![TriggerConfig::default()]);
        let mut c = e.configs()[0].clone();
        c.expressions.insert("beat".into(), "let = broken".into());
        e.update(0, c);
        assert!(e.views()[0].errors.contains_key("beat"));
    }

    #[test]
    fn classic_triggers_load_as_rules() {
        let e = engine();
        let t = TriggerConfig {
            players: PlayerChoice::Player(1),
            output: Some("O".into()),
            message: MessageKind::Cc,
            note: 9,
            enabled: EnabledMode::OnAir,
            ..Default::default()
        };
        load(&e, vec![t]);
        let c = &e.configs()[0];
        assert_eq!(c.message, MessageKind::Custom);
        assert_eq!(c.conditions, vec![Condition::OnAir { is: true }]);
        assert_eq!(c.actions.len(), 1);
    }

    // ---------------------------------------------------------- rules

    #[test]
    fn changing_a_note_releases_the_old_one_first() {
        let e = engine();
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Playing,
                vec![],
                vec![note(60)],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        let mut c = e.configs()[0].clone();
        c.actions = vec![note(61)];
        e.update(0, c);
        assert_eq!(
            sent(&e),
            vec![vec![0x90, 60, 100], vec![0x80, 60, 0], vec![0x90, 61, 100]]
        );
    }

    #[test]
    fn switching_off_releases_and_switching_on_resumes() {
        let e = engine();
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Playing,
                vec![],
                vec![note(60)],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        let mut c = e.configs()[0].clone();
        c.enabled = EnabledMode::Never;
        e.update(0, c.clone());
        assert!(!e.views()[0].tripped);
        c.enabled = EnabledMode::Always;
        e.update(0, c);
        assert!(e.views()[0].tripped);
        assert_eq!(sent(&e).len(), 3);
    }

    #[test]
    fn conditions_block_and_say_why() {
        let e = engine();
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Playing,
                vec![Condition::Tempo {
                    min: 125.0,
                    max: 130.0,
                }],
                vec![note(60)],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        let v = &e.views()[0];
        assert!(!v.tripped && !v.enabled);
        assert!(
            v.blocked_by.as_deref().unwrap().contains("tempo"),
            "{:?}",
            v.blocked_by
        );
        // Loosening the range activates it straight away.
        let mut c = v.config.clone();
        c.conditions = vec![Condition::Tempo {
            min: 110.0,
            max: 130.0,
        }];
        e.update(0, c);
        assert!(e.views()[0].tripped);
        assert!(e.views()[0].blocked_by.is_none());
    }

    #[test]
    fn on_air_and_master_events() {
        let e = engine();
        e.load(&settings(vec![
            rule(
                PlayerChoice::Player(1),
                TriggerEvent::OnAir,
                vec![],
                vec![note(1)],
            ),
            rule(
                PlayerChoice::Player(1),
                TriggerEvent::TempoMaster,
                vec![],
                vec![note(2)],
            ),
        ]));
        e.handle_status(&status(1, false, true, false));
        assert!(e.views()[0].tripped, "on air without playing");
        assert!(!e.views()[1].tripped);
        e.handle_status(&status(1, false, false, true));
        assert!(!e.views()[0].tripped);
        assert!(e.views()[1].tripped);
    }

    #[test]
    fn each_deck_activates_on_its_own_and_controls_itself() {
        let e = engine();
        let commands = capture_commands(&e);
        let master = Action::Deck {
            command: DeckCommand::BecomeMaster,
            deck: DeckTarget::Same,
            when: Phase::Start,
        };
        load(
            &e,
            vec![rule(
                PlayerChoice::Each,
                TriggerEvent::Playing,
                vec![],
                vec![master, note(60)],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        e.handle_status(&status(2, true, true, false));
        e.handle_status(&status(2, true, true, false));
        assert_eq!(
            *commands.lock(),
            vec![
                PlayerCommand::Deck(1, DeckCommand::BecomeMaster),
                PlayerCommand::Deck(2, DeckCommand::BecomeMaster)
            ]
        );
        assert_eq!(e.views()[0].active_decks, vec![1, 2]);
        e.handle_status(&status(1, false, true, false));
        assert_eq!(e.views()[0].active_decks, vec![2]);
        assert!(e.views()[0].tripped);
        e.device_lost(2);
        assert!(!e.views()[0].tripped);
        assert_eq!(
            sent(&e),
            vec![
                vec![0x90, 60, 100],
                vec![0x90, 60, 100],
                vec![0x80, 60, 0],
                vec![0x80, 60, 0]
            ]
        );
    }

    #[test]
    fn end_phase_actions_wait_for_the_end() {
        let e = engine();
        let commands = capture_commands(&e);
        let chain = Action::Deck {
            command: DeckCommand::Play,
            deck: DeckTarget::Player(2),
            when: Phase::End,
        };
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Playing,
                vec![],
                vec![chain],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        assert!(commands.lock().is_empty());
        e.handle_status(&status(1, false, true, false));
        assert_eq!(
            *commands.lock(),
            vec![PlayerCommand::Deck(2, DeckCommand::Play)]
        );
    }

    #[test]
    fn edits_and_the_switch_never_fire_one_off_actions() {
        let e = engine();
        let commands = capture_commands(&e);
        let master = Action::Deck {
            command: DeckCommand::BecomeMaster,
            deck: DeckTarget::Same,
            when: Phase::Start,
        };
        let chain = Action::Deck {
            command: DeckCommand::Play,
            deck: DeckTarget::Player(2),
            when: Phase::End,
        };
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Playing,
                vec![],
                vec![master.clone(), chain.clone(), note(60)],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        assert_eq!(
            *commands.lock(),
            vec![PlayerCommand::Deck(1, DeckCommand::BecomeMaster)]
        );
        // Editing an action while active swaps only what changed...
        let mut c = e.configs()[0].clone();
        c.actions = vec![master, chain, note(61)];
        e.update(0, c.clone());
        // ...and switching off and on, watching another deck and deleting stay quiet.
        c.enabled = EnabledMode::Never;
        e.update(0, c.clone());
        c.enabled = EnabledMode::Always;
        e.update(0, c.clone());
        c.players = PlayerChoice::Player(3);
        e.update(0, c);
        e.handle_status(&status(3, true, true, false));
        e.remove(0);
        let got = commands.lock().clone();
        assert_eq!(got.len(), 1, "{got:?}");
        let (on, off) = (|n| vec![0x90, n, 100], |n| vec![0x80, n, 0]);
        assert_eq!(
            sent(&e),
            vec![
                on(60),
                off(60),
                on(61),
                off(61),
                on(61),
                off(61),
                on(61),
                off(61)
            ]
        );
    }

    #[test]
    fn loading_while_decks_play_is_quiet() {
        let e = engine();
        let commands = capture_commands(&e);
        let master = Action::Deck {
            command: DeckCommand::BecomeMaster,
            deck: DeckTarget::Same,
            when: Phase::Start,
        };
        e.load(&settings(vec![rule(
            PlayerChoice::Each,
            TriggerEvent::Playing,
            vec![],
            vec![master, note(60)],
        )]));
        e.handle_status(&status(1, true, true, false));
        assert!(commands.lock().is_empty(), "deck 1 was already playing");
        assert_eq!(sent(&e), vec![vec![0x90, 60, 100]], "but its note follows");
        e.handle_status(&status(2, false, true, false));
        e.handle_status(&status(2, true, true, false));
        assert_eq!(
            *commands.lock(),
            vec![PlayerCommand::Deck(2, DeckCommand::BecomeMaster)],
            "deck 2 starting is news"
        );
    }

    #[test]
    fn going_online_mid_set_is_quiet_even_later() {
        let e = engine();
        let commands = capture_commands(&e);
        let rec = Action::Recording {
            start: true,
            when: Phase::Start,
        };
        e.load(&settings(vec![rule(
            PlayerChoice::Player(1),
            TriggerEvent::Playing,
            vec![],
            vec![rec],
        )]));
        // However long after loading, the first status shows what was going on before.
        thread::sleep(Duration::from_millis(50));
        e.handle_status(&status(1, true, true, false));
        assert!(commands.lock().is_empty());
        e.handle_status(&status(1, false, true, false));
        e.handle_status(&status(1, true, true, false));
        assert_eq!(
            *commands.lock(),
            vec![PlayerCommand::Recording(true)],
            "starting again is news"
        );
    }

    #[test]
    fn a_deck_coming_back_is_quiet() {
        let e = engine();
        let commands = capture_commands(&e);
        let master = Action::Deck {
            command: DeckCommand::BecomeMaster,
            deck: DeckTarget::Same,
            when: Phase::Start,
        };
        for players in [PlayerChoice::Each, PlayerChoice::Player(1)] {
            commands.lock().clear();
            load(
                &e,
                vec![rule(
                    players,
                    TriggerEvent::Playing,
                    vec![],
                    vec![master.clone(), note(60)],
                )],
            );
            e.handle_status(&status(1, true, true, false));
            e.device_lost(1);
            e.handle_status(&status(1, true, true, false));
            let got = commands.lock().clone();
            assert_eq!(
                got,
                vec![PlayerCommand::Deck(1, DeckCommand::BecomeMaster)],
                "{players:?}"
            );
        }
    }

    #[test]
    fn the_end_goes_to_the_deck_it_started_for() {
        let e = engine();
        let commands = capture_commands(&e);
        let on = Action::Deck {
            command: DeckCommand::OnAir,
            deck: DeckTarget::Same,
            when: Phase::Start,
        };
        let off = Action::Deck {
            command: DeckCommand::OffAir,
            deck: DeckTarget::Same,
            when: Phase::End,
        };
        load(
            &e,
            vec![rule(
                PlayerChoice::Any,
                TriggerEvent::Playing,
                vec![],
                vec![on, off],
            )],
        );
        e.handle_status(&status(3, true, true, false));
        e.handle_status(&status(2, true, true, false));
        e.handle_status(&status(3, false, true, false));
        // Any Player rescores a deck it follows on its next packet (as classic BLT did).
        e.handle_status(&status(2, false, true, false));
        e.handle_status(&status(2, false, true, false));
        let got = commands.lock().clone();
        assert_eq!(
            got,
            vec![
                PlayerCommand::Deck(3, DeckCommand::OnAir),
                PlayerCommand::Deck(3, DeckCommand::OffAir)
            ]
        );
    }

    #[test]
    fn clock_and_link_options_change_without_a_restart() {
        let e = engine();
        let clock = |send_stop| Action::MidiClock {
            output: Some("C".into()),
            send_start: true,
            start: ClockStart::Start,
            send_stop,
        };
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Playing,
                vec![],
                vec![clock(true), note(60)],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        let mut c = e.configs()[0].clone();
        c.actions = vec![
            clock(false),
            Action::MidiNote {
                output: Some("Out".into()),
                note: 60,
                velocity: 90,
                channel: 1,
            },
        ];
        e.update(0, c);
        e.handle_status(&status(1, false, true, false));
        let got: Vec<u8> = e
            .outputs
            .midi
            .history()
            .into_iter()
            .map(|(_, b)| b[0])
            .filter(|b| *b != 0xf8)
            .collect();
        assert_eq!(
            got,
            vec![0xfa, 0x90, 0x80],
            "one Start, one note, and no Stop once it was switched off"
        );
        assert!(Action::LinkSync {
            bars: true,
            transport: true
        }
        .holds_same(&Action::LinkSync {
            bars: false,
            transport: true
        }));
        assert!(!Action::LinkSync {
            bars: true,
            transport: true
        }
        .holds_same(&Action::LinkSync {
            bars: true,
            transport: false
        }));
    }

    #[test]
    fn a_stale_pulse_leaves_a_held_note_alone() {
        let e = engine();
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Beat,
                vec![],
                vec![note(60)],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        e.handle_beat(&beat(1, 2, false));
        let mut c = e.configs()[0].clone();
        c.event = TriggerEvent::Playing;
        e.update(0, c);
        assert!(e.views()[0].tripped);
        thread::sleep(Duration::from_millis(PULSE_MS + 80));
        let h = sent(&e);
        assert_eq!(h.last(), Some(&vec![0x90, 60, 100]), "{h:?}");
    }

    #[test]
    fn a_problem_outlasts_the_pulse_release() {
        let e = engine();
        let rec = Action::Recording {
            start: true,
            when: Phase::Start,
        };
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Beat,
                vec![],
                vec![rec, note(36)],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        e.handle_beat(&beat(1, 2, false));
        assert!(e.views()[0].last_error.is_some());
        thread::sleep(Duration::from_millis(PULSE_MS + 80));
        assert!(e.views()[0].last_error.is_some(), "the note-off hid it");
    }

    #[test]
    fn converted_triggers_keep_their_enabled_value() {
        let classic = |enabled| {
            rules::normalize(TriggerConfig {
                enabled,
                ..Default::default()
            })
        };
        for mode in [
            EnabledMode::Always,
            EnabledMode::Never,
            EnabledMode::OnAir,
            EnabledMode::Custom,
        ] {
            assert_eq!(rules::classic_enabled(&classic(mode)), mode);
        }
    }

    #[test]
    fn a_condition_coming_true_on_the_decks_fires_start_actions() {
        let e = engine();
        let commands = capture_commands(&e);
        load(&e, crate::features::Feature::AutoRecord.build(None));
        e.handle_status(&status(1, true, false, false));
        assert!(
            commands.lock().is_empty(),
            "playing, but with the fader down"
        );
        e.handle_status(&status(1, true, true, false));
        assert_eq!(*commands.lock(), vec![PlayerCommand::Recording(true)]);
    }

    #[test]
    fn deck_features_control_the_right_decks() {
        use crate::features::{self, Feature};
        let e = engine();
        let commands = capture_commands(&e);
        let mut next = Feature::PlayNext.build(None).remove(0);
        features::set_play_next(&mut next, 1, 2);
        let mut triggers = Feature::AutoMaster.build(None);
        triggers.push(next);
        load(&e, triggers);
        e.handle_status(&status(1, false, true, false));
        e.handle_status(&status(2, false, true, false));
        e.handle_status(&status(2, true, true, false));
        assert_eq!(
            *commands.lock(),
            vec![PlayerCommand::Deck(2, DeckCommand::BecomeMaster)],
            "the deck that started takes over"
        );
        commands.lock().clear();
        e.handle_status(&status(1, true, true, false));
        e.handle_status(&status(1, false, true, false));
        let got = commands.lock().clone();
        assert_eq!(
            got,
            vec![
                PlayerCommand::Deck(1, DeckCommand::BecomeMaster),
                PlayerCommand::Deck(2, DeckCommand::Play)
            ],
            "{got:?}"
        );
    }

    #[test]
    fn beat_lights_modes_are_mutually_exclusive() {
        use crate::config::EnabledMode;
        use crate::features::{Feature, PULSE_FEATURES};
        let e = engine();
        let all: Vec<_> = PULSE_FEATURES
            .into_iter()
            .flat_map(|f| f.build(Some("Out".into())))
            .collect();
        load(&e, all);
        let pulse_on = || {
            e.views()
                .into_iter()
                .filter_map(|v| {
                    Feature::of(&v.config)
                        .filter(|(f, _)| f.is_pulse() && rules::is_on(&v.config))
                        .map(|(f, _)| f)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(pulse_on().len(), 3, "all three start on for this test");

        // Same steps as the Triggers page's set_pulse_mode: others off, then chosen on,
        // re-reading views between each write.
        for mode in [Feature::BarFlash, Feature::PhraseFlash, Feature::BeatFlash] {
            for f in PULSE_FEATURES {
                if f == mode {
                    continue;
                }
                for config in f.build(Some("Out".into())) {
                    let views = e.views();
                    if let Some(v) = views.iter().find(|v| v.config.uuid == config.uuid) {
                        let mut c = v.config.clone();
                        c.enabled = EnabledMode::Never;
                        e.update(v.index, c);
                    }
                }
            }
            for config in mode.build(Some("Out".into())) {
                let views = e.views();
                if let Some(v) = views.iter().find(|v| v.config.uuid == config.uuid) {
                    let mut c = v.config.clone();
                    c.enabled = EnabledMode::Always;
                    e.update(v.index, c);
                }
            }
            assert_eq!(pulse_on(), vec![mode], "{mode:?} must be the only pulse on");
        }
    }

    #[test]
    fn on_air_lights_give_each_deck_its_own_light() {
        use crate::features::Feature;
        let e = engine();
        load(&e, Feature::OnAirLights.build(Some("Out".into())));
        for n in [1, 2] {
            e.handle_status(&status(n, false, false, false));
        }
        e.handle_status(&status(2, true, true, false));
        e.handle_status(&status(1, true, false, false));
        e.handle_status(&status(1, true, true, false));
        e.handle_status(&status(2, true, false, false));
        let on_air_2 = Feature::OnAirLights.note(Some(2)).unwrap();
        let on_air_1 = Feature::OnAirLights.note(Some(1)).unwrap();
        assert_eq!(
            sent(&e),
            vec![
                vec![0x90, on_air_2, 127],
                vec![0x90, on_air_1, 127],
                vec![0x80, on_air_2, 0]
            ]
        );
    }

    #[test]
    fn beats_pulse_and_release() {
        let e = engine();
        e.load(&settings(vec![
            rule(
                PlayerChoice::Master,
                TriggerEvent::Beat,
                vec![],
                vec![note(36)],
            ),
            rule(
                PlayerChoice::Master,
                TriggerEvent::Downbeat,
                vec![],
                vec![note(37)],
            ),
        ]));
        e.handle_status(&status(1, true, true, true));
        e.handle_beat(&beat(1, 2, true));
        e.handle_beat(&beat(2, 1, false));
        assert_eq!(
            sent(&e),
            vec![vec![0x90, 36, 100]],
            "only the master's beat, and not a downbeat"
        );
        assert!(!e.views()[0].tripped, "pulses don't stay tripped");
        assert_eq!(e.views()[0].fire_count, 1);
        thread::sleep(Duration::from_millis(PULSE_MS + 80));
        assert_eq!(
            sent(&e),
            vec![vec![0x90, 36, 100], vec![0x80, 36, 0]],
            "released after the pulse"
        );
        e.handle_beat(&beat(1, 1, true));
        assert!(sent(&e).contains(&vec![0x90, 37, 100]), "downbeat fires");
    }

    #[test]
    fn beats_respect_conditions_and_the_switch() {
        let e = engine();
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Beat,
                vec![Condition::OnAir { is: true }],
                vec![note(36)],
            )],
        );
        e.handle_status(&status(1, true, false, false));
        e.handle_beat(&beat(1, 1, false));
        assert!(sent(&e).is_empty());
        e.handle_status(&status(1, true, true, false));
        let mut c = e.configs()[0].clone();
        c.enabled = EnabledMode::Never;
        e.update(0, c);
        e.handle_beat(&beat(1, 1, false));
        assert!(sent(&e).is_empty());
    }

    #[test]
    fn phrases_fire_on_their_first_bar() {
        let e = engine();
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::EveryBars(4),
                vec![],
                vec![note(40)],
            )],
        );
        // Status shows beat 12 (bar 3, beat 4): the next downbeat starts bar 4.
        e.handle_status(&status_at(1, true, true, false, 12));
        e.handle_beat(&beat(1, 1, false));
        assert!(sent(&e).is_empty());
        // Beat 16 is the last of bar 4: the next downbeat starts bar 5, a new phrase.
        e.handle_status(&status_at(1, true, true, false, 16));
        e.handle_beat(&beat(1, 1, false));
        assert_eq!(sent(&e), vec![vec![0x90, 40, 100]]);
    }

    #[test]
    fn track_loads_fire_once_metadata_arrives() {
        let env = Arc::new(TestEnv::default());
        let e = engine_with(env.clone());
        let rule_config = rule(
            PlayerChoice::Any,
            TriggerEvent::TrackLoaded,
            vec![Condition::Track {
                field: TrackField::Title,
                text: "intro".into(),
                negate: false,
            }],
            vec![note(50)],
        );
        load(&e, vec![rule_config]);
        e.handle_status(&loaded(2, 7));
        assert!(
            sent(&e).is_empty(),
            "the first look only learns what is loaded"
        );
        e.handle_status(&loaded(2, 8));
        assert!(sent(&e).is_empty(), "waits for the new track's metadata");
        let data = TrackData {
            reference: Some(DataReference {
                player: 2,
                slot: TrackSourceSlot::UsbSlot.into(),
                rekordbox_id: 8,
                track_type: 1,
            }),
            metadata: Some(TrackMetadata {
                title: "Intro Tool".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        env.tracks.lock().insert(2, Arc::new(data));
        e.handle_status(&loaded(2, 8));
        e.handle_status(&loaded(2, 8));
        assert_eq!(sent(&e), vec![vec![0x90, 50, 100]], "fires once");
        assert_eq!(e.views()[0].last_fired.map(|(_, d)| d), Some(Some(2)));
    }

    #[test]
    fn osc_actions_fill_in_placeholders() {
        let receiver = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let port = receiver.local_addr().unwrap().port();
        let e = engine();
        let osc = Action::Osc {
            host: "127.0.0.1".into(),
            port,
            address: "/deck/{deck}".into(),
            args: "{active} \"{trigger}\"".into(),
            when: Phase::Start,
        };
        let mut c = rule(
            PlayerChoice::Player(3),
            TriggerEvent::Playing,
            vec![],
            vec![osc],
        );
        c.comment = "Lights".into();
        load(&e, vec![c]);
        e.handle_status(&status(3, true, true, false));
        let mut buf = [0u8; 256];
        let (n, _) = receiver.recv_from(&mut buf).unwrap();
        let (_, packet) = rosc::decoder::decode_udp(&buf[..n]).unwrap();
        let rosc::OscPacket::Message(m) = packet else {
            panic!("expected a message")
        };
        assert_eq!(m.addr, "/deck/3");
        assert_eq!(
            m.args,
            vec![
                rosc::OscType::Int(1),
                rosc::OscType::String("Lights".into())
            ]
        );
    }

    #[test]
    fn failures_show_on_the_trigger() {
        let e = engine();
        let rec = Action::Recording {
            start: true,
            when: Phase::Start,
        };
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Playing,
                vec![],
                vec![rec],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        let err = e.views()[0].last_error.clone().unwrap();
        assert!(
            err.contains("Start recording") && err.contains("Not connected"),
            "{err}"
        );
        // Once commands get through, the error clears.
        let _ = capture_commands(&e);
        e.simulate_message(0, true);
        assert!(e.views()[0].last_error.is_none());
    }

    #[test]
    fn test_button_fires_momentary_triggers() {
        let e = engine();
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Beat,
                vec![],
                vec![note(36)],
            )],
        );
        e.simulate_message(0, true);
        assert_eq!(sent(&e), vec![vec![0x90, 36, 100]]);
        e.simulate_message(0, false);
        assert_eq!(sent(&e).len(), 1, "nothing to release by hand");
    }

    #[test]
    fn removing_a_trigger_mid_pulse_still_releases() {
        let e = engine();
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Beat,
                vec![],
                vec![note(36)],
            )],
        );
        e.handle_status(&status(1, true, true, false));
        e.handle_beat(&beat(1, 3, false));
        e.remove(0);
        thread::sleep(Duration::from_millis(PULSE_MS + 80));
        assert_eq!(sent(&e), vec![vec![0x90, 36, 100], vec![0x80, 36, 0]]);
    }

    #[test]
    fn move_to_reorders() {
        let e = engine();
        let a = TriggerConfig {
            comment: "a".into(),
            ..Default::default()
        };
        let b = TriggerConfig {
            comment: "b".into(),
            ..Default::default()
        };
        load(&e, vec![a, b]);
        e.move_to(1, 0);
        assert_eq!(
            e.configs()
                .iter()
                .map(|c| c.comment.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "a"]
        );
    }

    #[test]
    fn a_retired_trigger_ignores_events_already_in_flight() {
        let e = engine();
        load(
            &e,
            vec![
                rule(
                    PlayerChoice::Player(1),
                    TriggerEvent::Playing,
                    vec![],
                    vec![note(60)],
                ),
                rule(
                    PlayerChoice::Player(1),
                    TriggerEvent::Beat,
                    vec![],
                    vec![note(61)],
                ),
            ],
        );
        // As if a status or beat had picked the triggers up just before their removal
        // cleaned them up: they are still in the list it works through.
        for (i, t) in e.triggers.read().clone().iter().enumerate() {
            e.cleanup_trigger(i, t);
        }
        e.handle_status(&status(1, true, true, false));
        e.handle_beat(&beat(1, 2, false));
        assert!(sent(&e).is_empty(), "{:?}", sent(&e));
        assert!(e.views().iter().all(|v| !v.tripped));
    }

    #[test]
    fn enabled_filter_errors_show_on_the_trigger() {
        let e = engine();
        let mut t = TriggerConfig {
            players: PlayerChoice::Player(1),
            enabled: EnabledMode::Custom,
            ..Default::default()
        };
        t.expressions
            .insert("enabled".into(), "no_such_function(1)".into());
        load(&e, vec![t]);
        e.handle_status(&status(1, true, true, false));
        let view = &e.views()[0];
        assert!(!view.tripped);
        let err = view.last_error.clone().expect("the failure shows");
        assert!(err.contains("no_such_function"), "{err}");
    }

    #[test]
    fn osc_beat_placeholders_follow_the_beat_packet() {
        let receiver = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let port = receiver.local_addr().unwrap().port();
        let e = engine();
        let osc = Action::Osc {
            host: "127.0.0.1".into(),
            port,
            address: "/bar".into(),
            args: "{beat} {bar_beat}".into(),
            when: Phase::Start,
        };
        load(
            &e,
            vec![rule(
                PlayerChoice::Player(1),
                TriggerEvent::Downbeat,
                vec![],
                vec![osc],
            )],
        );
        // The status still describes beat 12 (the 4th of its bar) when the downbeat
        // of the next bar arrives.
        e.handle_status(&status_at(1, true, true, false, 12));
        e.handle_beat(&beat(1, 1, false));
        let mut buf = [0u8; 256];
        let (n, _) = receiver.recv_from(&mut buf).unwrap();
        let (_, packet) = rosc::decoder::decode_udp(&buf[..n]).unwrap();
        let rosc::OscPacket::Message(m) = packet else {
            panic!("expected a message")
        };
        assert_eq!(m.args, vec![rosc::OscType::Int(13), rosc::OscType::Int(1)]);
    }

    #[test]
    fn editing_global_expressions_keeps_triggers_running() {
        let e = engine();
        let mut t = rule(
            PlayerChoice::Player(1),
            TriggerEvent::Playing,
            vec![],
            vec![note(60)],
        );
        t.expressions
            .insert("setup".into(), "locals[\"kept\"] = true;".into());
        t.expressions
            .insert("tracked".into(), "locals[\"doubled\"] = double(21);".into());
        let mut old = settings(vec![t]);
        old.expressions
            .insert("setup".into(), "globals.increment(\"setups\");".into());
        old.expressions.insert(
            "shutdown".into(),
            "globals.increment(\"shutdowns\");".into(),
        );
        e.load(&old);
        e.settled();
        e.handle_status(&status(1, true, true, false));
        assert_eq!(sent(&e), vec![vec![0x90, 60, 100]]);
        assert!(
            e.locals(0).unwrap().get("doubled").is_unit(),
            "no double() yet"
        );

        // A new shared function: the trigger's expressions are recompiled to use it.
        let mut new = old.clone();
        new.expressions
            .insert("shared".into(), "fn double(x) { x * 2 }".into());
        e.update_globals(&old, &new);
        e.handle_status(&status(1, true, true, false));
        let locals = e.locals(0).unwrap();
        assert_eq!(locals.get("doubled").as_int().unwrap(), 42);
        assert!(locals.get("kept").as_bool().unwrap(), "trigger state kept");
        assert!(
            e.expressions.globals.get("shutdowns").is_unit(),
            "setup unchanged"
        );

        // A new setup expression: the old shutdown, then the new setup, run.
        let mut newer = new.clone();
        newer
            .expressions
            .insert("setup".into(), "globals[\"new_setup\"] = true;".into());
        e.update_globals(&new, &newer);
        assert_eq!(e.expressions.globals.get("shutdowns").as_int().unwrap(), 1);
        assert!(e.expressions.globals.get("new_setup").as_bool().unwrap());
        assert_eq!(e.expressions.globals.get("setups").as_int().unwrap(), 1);

        // Held outputs carried on throughout: no note-off, still tripped.
        assert_eq!(sent(&e), vec![vec![0x90, 60, 100]]);
        assert!(e.views()[0].tripped);
    }
}
