//! Interpolates the playback position of each player within its track, using beat
//! grids, status packets, beat packets and (on CDJ-3000s) precise position packets.
//! Port of `org.deepsymmetry.beatlink.data.TimeFinder`.

use crate::beat_finder::BeatFinder;
use crate::clock::monotonic_nanos;
use crate::data::BeatGrid;
use crate::listeners::ListenerSet;
use crate::metadata_finder::MetadataFinder;
use crate::packets::{Beat, CdjStatus, DeviceUpdate, PrecisePosition};
use crate::util::pitch_to_multiplier;
use crate::virtual_cdj::VirtualCdj;
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Weak};

/// What we know about where a player is in its track.
#[derive(Debug, Clone)]
pub struct TrackPosition {
    /// Monotonic nanoseconds when this was determined.
    pub timestamp: u64,
    /// Position in the track, in milliseconds.
    pub milliseconds: i64,
    pub beat_number: i64,
    pub definitive: bool,
    pub playing: bool,
    pub pitch: f64,
    pub reverse: bool,
    pub beat_grid: Arc<BeatGrid>,
    pub precise: bool,
    pub from_beat: bool,
}

impl TrackPosition {
    /// Where the player should be now, extrapolating from this update.
    pub fn interpolate(&self, now: u64) -> i64 {
        if !self.playing {
            return self.milliseconds;
        }
        let elapsed = (now.saturating_sub(self.timestamp) / 1_000_000) as f64;
        let moved = (self.pitch * elapsed).round() as i64;
        if self.reverse {
            self.milliseconds - moved
        } else {
            self.milliseconds + moved
        }
    }
}

/// When a precise position packet arrived and the position it reported.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PreciseSample {
    timestamp: u64,
    milliseconds: i64,
}

/// Precise position packets arriving closer together than this, or further
/// apart than the maximum (some were lost), are not used to judge motion.
const MOTION_GAP_NS: std::ops::RangeInclusive<u64> = 15_000_000..=150_000_000;

/// Whether two precise position packets show that a player set to play at
/// `speed` has stopped or started, as `(playing, reverse)`. A playing CDJ-3000's
/// position always advances from one packet to the next (about 30 ms apart), and
/// a paused one's never changes. Status packets lag both edges by up to about
/// 70–200 ms, so the packets themselves are the earlier signal. `None` leaves it
/// to the status: when the packets are too close or far apart, the player plays
/// too slowly for a still position to mean anything, or the position moved in a
/// way that is not playback at this pitch (a jog, cue or needle search).
fn motion_between(
    previous: PreciseSample,
    current: PreciseSample,
    speed: f64,
) -> Option<(bool, bool)> {
    let gap = current.timestamp.checked_sub(previous.timestamp)?;
    if !MOTION_GAP_NS.contains(&gap) {
        return None;
    }
    let expected = speed.abs() * gap as f64 / 1e6;
    if expected < 3.0 {
        return None;
    }
    let delta = current.milliseconds - previous.milliseconds;
    if delta == 0 {
        return Some((false, false));
    }
    // Playback at this pitch moves about `expected` ms per gap; a jog or seek is
    // almost never that close. Matching it means the deck is playing even when
    // the status has not caught up yet (and the reverse for going backwards).
    let ratio = delta as f64 / expected;
    if (0.7..=1.4).contains(&ratio) {
        Some((true, false))
    } else if (-1.4..=-0.7).contains(&ratio) {
        Some((true, true))
    } else {
        None
    }
}

/// TEMPORARY diagnostics: when `BLT_TRACE_POSITIONS` names a file, every position
/// update and lookup is written there.
mod trace {
    use parking_lot::Mutex;
    use std::io::Write;
    use std::sync::OnceLock;

    static OUT: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();

    fn out() -> &'static Option<Mutex<std::fs::File>> {
        OUT.get_or_init(|| {
            std::env::var_os("BLT_TRACE_POSITIONS")
                .and_then(|p| std::fs::File::create(p).ok())
                .map(Mutex::new)
        })
    }

    /// Whether tracing is on, so callers can skip work done only to trace it.
    pub fn enabled() -> bool {
        out().is_some()
    }

    pub fn line(args: std::fmt::Arguments) {
        if let Some(f) = out() {
            let _ = writeln!(f.lock(), "{args}");
        }
    }
}

/// Reports a change in a player's position (including significant jumps).
#[derive(Debug, Clone)]
pub struct PositionUpdate {
    pub player: u8,
    pub position: Option<TrackPosition>,
    pub beat: Option<Arc<Beat>>,
}

/// Tracks player positions.
pub struct TimeFinder {
    me: Weak<TimeFinder>,
    /// Where precise position packets learn whether their player is moving.
    virtual_cdj: Arc<VirtualCdj>,
    metadata_finder: Arc<MetadataFinder>,
    running: AtomicBool,
    positions: RwLock<HashMap<u8, TrackPosition>>,
    /// The latest precise position packet from each player, to tell whether it moved.
    last_precise: Mutex<HashMap<u8, PreciseSample>>,
    /// Allowed drift (ms) before an update is considered a jump worth reporting.
    pub slack: AtomicI64,
    pub position_update: ListenerSet<PositionUpdate>,
}

impl TimeFinder {
    pub fn new(
        virtual_cdj: &Arc<VirtualCdj>,
        beat_finder: &Arc<BeatFinder>,
        metadata_finder: Arc<MetadataFinder>,
    ) -> Arc<Self> {
        let finder = Arc::new_cyclic(|me| TimeFinder {
            me: me.clone(),
            virtual_cdj: virtual_cdj.clone(),
            metadata_finder,
            running: AtomicBool::new(false),
            positions: RwLock::new(HashMap::new()),
            last_precise: Mutex::new(HashMap::new()),
            slack: AtomicI64::new(50),
            position_update: ListenerSet::new(),
        });
        let w = finder.me.clone();
        virtual_cdj.update.add(move |u: &DeviceUpdate| {
            if let (Some(f), DeviceUpdate::Cdj(s)) = (w.upgrade(), u) {
                if f.is_running() {
                    f.handle_status(s);
                }
            }
        });
        let w = finder.me.clone();
        beat_finder.beat_internal.add(move |b: &Arc<Beat>| {
            if let Some(f) = w.upgrade() {
                if f.is_running() {
                    f.handle_beat(b);
                }
            }
        });
        let w = finder.me.clone();
        beat_finder
            .precise_position
            .add(move |p: &Arc<PrecisePosition>| {
                if let Some(f) = w.upgrade() {
                    if f.is_running() {
                        f.handle_precise(p);
                    }
                }
            });
        let w = finder.me.clone();
        finder.metadata_finder.track_update.add(move |u| {
            if let Some(f) = w.upgrade() {
                if u.data.as_ref().and_then(|d| d.beat_grid.clone()).is_none() {
                    f.positions.write().remove(&u.player);
                }
            }
        });
        finder
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
    pub fn start(&self) {
        self.running.store(true, Ordering::SeqCst);
    }
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.positions.write().clear();
        self.last_precise.lock().clear();
    }

    /// The interpolated playback position for a player, in milliseconds.
    pub fn time_for(&self, player: u8) -> Option<i64> {
        let now = monotonic_nanos();
        let found = self
            .positions
            .read()
            .get(&player)
            .map(|p| (p.interpolate(now), p.beat_grid.clone(), p.pitch));
        let t = found.as_ref().map(|(t, _, _)| *t);
        if !trace::enabled() {
            return t; // The rest only describes the lookup for the trace.
        }
        if let Some((ms, grid, pitch)) = &found {
            // Beat number plus the fraction of the way to the next beat.
            let beat = grid.find_beat_at_time((*ms).max(0) as u64);
            let phase = if beat >= 1 && beat < grid.beat_count() as i64 {
                let start = grid.time_within_track(beat) as f64;
                let next = grid.time_within_track(beat + 1) as f64;
                beat as f64 + (*ms as f64 - start) / (next - start).max(1.0)
            } else {
                f64::NAN
            };
            let beat_ms = if beat >= 1 && beat < grid.beat_count() as i64 {
                // Saturating: a damaged grid can have beats out of order.
                grid.time_within_track(beat + 1)
                    .saturating_sub(grid.time_within_track(beat)) as f64
                    / pitch.max(0.01)
            } else {
                f64::NAN
            };
            trace::line(format_args!(
                "Q {now} {player} {t:?} phase={phase:.4} beatms={beat_ms:.1}"
            ));
        } else {
            trace::line(format_args!("Q {now} {player} {t:?}"));
        }
        t
    }

    /// The latest position update for a player.
    pub fn latest_position_for(&self, player: u8) -> Option<TrackPosition> {
        self.positions.read().get(&player).cloned()
    }

    fn grid_for(&self, player: u8) -> Option<Arc<BeatGrid>> {
        self.metadata_finder
            .latest_track_data(player)
            .and_then(|d| d.beat_grid.clone())
    }

    fn time_of_beat(grid: &BeatGrid, beat: i64) -> i64 {
        if beat <= grid.beat_count() as i64 {
            return grid.time_within_track(beat) as i64;
        }
        if grid.beat_count() < 2 {
            return grid.time_within_track(1) as i64;
        }
        let last = grid.beat_count() as i64;
        let interval =
            grid.time_within_track(last) as i64 - grid.time_within_track(last - 1) as i64;
        grid.time_within_track(last) as i64 + interval * (beat - last)
    }

    /// The best guess at where a player is when all we know is that it is
    /// playing forward somewhere in `beat`: the middle of that beat.
    ///
    /// Java guesses the start of the beat, which leaves the guess up to a whole
    /// beat behind. That is worse than it sounds: if the next beat packet comes
    /// before another status, [`Self::beat_started`] sees a position at the very
    /// start of its beat, takes the packet for that same beat, and the position
    /// stays one beat behind for as long as the player keeps playing. From the
    /// middle, the guess is never more than half a beat out, and the next beat
    /// packet always counts as the next beat and puts the position right.
    fn mid_beat(grid: &BeatGrid, beat: i64) -> i64 {
        (Self::time_of_beat(grid, beat) + Self::time_of_beat(grid, beat + 1)) / 2
    }

    /// The beat a beat packet starts, given the position before it and the
    /// packet's tempo (BPM × 100). Normally the beat after the last position's,
    /// but a status that reported the new beat can arrive just before that
    /// beat's packet; a position less than a fifth of the way into its beat
    /// means that happened, and the packet starts the same beat (Java's rule).
    fn beat_started(last: &TrackPosition, grid: &BeatGrid, bpm: u32) -> i64 {
        let distance_into_beat =
            last.milliseconds - grid.time_within_track(last.beat_number) as i64;
        let far_enough = if bpm > 0 {
            6_000_000 / i64::from(bpm) / 5
        } else {
            0
        };
        if distance_into_beat >= far_enough {
            (last.beat_number + 1).min(grid.beat_count() as i64)
        } else {
            last.beat_number
        }
    }

    fn adjacent_cue(&self, status: &CdjStatus, grid: &BeatGrid) -> Option<i64> {
        let data = self
            .metadata_finder
            .latest_track_data(status.device_number())?;
        let cues = data.cue_list.as_ref()?;
        let new_beat = status.beat_number_or_negative();
        for entry in &cues.entries {
            let entry_beat = grid.find_beat_at_time(entry.cue_time.max(0) as u64);
            if (new_beat - entry_beat).abs() < 2 {
                return Some(entry.cue_time);
            }
            if entry_beat > new_beat {
                break;
            }
        }
        None
    }

    fn interpolate_from_update(
        &self,
        last: &TrackPosition,
        status: &CdjStatus,
        grid: &BeatGrid,
    ) -> i64 {
        let beat_number = status.beat_number_or_negative();
        let no_longer_playing = !status.is_playing();
        if last.playing && no_longer_playing {
            if let Some(t) = self.adjacent_cue(status, grid) {
                return t;
            }
        }
        if !last.playing {
            if last.beat_number == beat_number && no_longer_playing {
                return last.milliseconds;
            } else if no_longer_playing {
                if beat_number < 0 {
                    return -1;
                }
                return Self::time_of_beat(grid, beat_number);
            }
        }
        let elapsed = (status.timestamp().saturating_sub(last.timestamp) / 1_000_000) as f64;
        let moved = (last.pitch * elapsed).round() as i64;
        let interpolated = if last.reverse {
            (last.milliseconds - moved).max(0)
        } else {
            last.milliseconds + moved
        };
        if (grid.find_beat_at_time(interpolated.max(0) as u64) - beat_number).abs() < 2 {
            return interpolated;
        }
        if status.is_playing_forwards() {
            Self::mid_beat(grid, beat_number)
        } else {
            grid.time_within_track((beat_number + 1).min(grid.beat_count() as i64)) as i64
        }
    }

    fn publish(&self, player: u8, new: Option<TrackPosition>, beat: Option<Arc<Beat>>) {
        let old = match &new {
            Some(p) => self.positions.write().insert(player, p.clone()),
            None => self.positions.write().remove(&player),
        };
        if let Some(n) = &new {
            let kind = if n.from_beat {
                "beat"
            } else if n.precise {
                "precise"
            } else {
                "status"
            };
            let snap = old
                .as_ref()
                .map(|o| n.milliseconds - o.interpolate(n.timestamp));
            trace::line(format_args!(
                "P {} {player} {kind} ts={} ms={} playing={} pitch={:.5} rev={} beat={} snap={snap:?}",
                monotonic_nanos(),
                n.timestamp,
                n.milliseconds,
                n.playing,
                n.pitch,
                n.reverse,
                n.beat_number
            ));
        }
        let significant = match (&old, &new) {
            (None, None) => false,
            (Some(_), None) | (None, Some(_)) => true,
            (Some(o), Some(n)) => {
                let now = monotonic_nanos();
                let skew = (o.interpolate(now) - n.interpolate(now)).abs();
                let tolerance = if o.playing {
                    self.slack.load(Ordering::Relaxed)
                } else {
                    0
                };
                o.playing != n.playing
                    || o.reverse != n.reverse
                    || skew > tolerance
                    || beat.is_some()
            }
        };
        if significant {
            self.position_update.deliver(&PositionUpdate {
                player,
                position: new,
                beat,
            });
        }
    }

    fn handle_status(&self, status: &CdjStatus) {
        let player = status.device_number();
        trace::line(format_args!(
            "S {} {player} ts={} beat={} playing={} fwd={} pitch={:.5}",
            monotonic_nanos(),
            status.timestamp(),
            status.beat_number_or_negative(),
            status.is_playing(),
            status.is_playing_forwards(),
            pitch_to_multiplier(status.pitch)
        ));
        let last = self.positions.read().get(&player).cloned();
        if last.as_ref().map(|l| l.precise).unwrap_or(false) {
            return;
        }
        let Some(grid) = self.grid_for(player) else {
            if last.is_some() {
                self.publish(player, None, None);
            }
            return;
        };
        let beat_number = status.beat_number_or_negative();
        if beat_number < 0 {
            self.publish(player, None, None);
            return;
        }
        let new = match &last {
            Some(l) if Arc::ptr_eq(&l.beat_grid, &grid) => {
                if l.timestamp >= status.timestamp() {
                    return;
                }
                let t = self.interpolate_from_update(l, status, &grid);
                let reverse = status.is_playing_backwards();
                TrackPosition {
                    timestamp: status.timestamp(),
                    milliseconds: t,
                    beat_number,
                    definitive: false,
                    playing: status.is_playing() && (!reverse || t > 0),
                    pitch: pitch_to_multiplier(status.pitch),
                    reverse,
                    beat_grid: grid,
                    precise: false,
                    from_beat: false,
                }
            }
            _ => {
                // A player first seen mid-track while playing has long left any
                // cue it started from; see `mid_beat`.
                let t = if status.is_playing_forwards() {
                    Self::mid_beat(&grid, beat_number)
                } else {
                    self.adjacent_cue(status, &grid)
                        .unwrap_or_else(|| Self::time_of_beat(&grid, beat_number))
                };
                TrackPosition {
                    timestamp: status.timestamp(),
                    milliseconds: t,
                    beat_number,
                    definitive: false,
                    playing: status.is_playing(),
                    pitch: pitch_to_multiplier(status.pitch),
                    reverse: status.is_playing_backwards(),
                    beat_grid: grid,
                    precise: false,
                    from_beat: false,
                }
            }
        };
        self.publish(player, Some(new), None);
    }

    fn handle_beat(&self, beat: &Arc<Beat>) {
        let player = beat.device_number();
        if player >= 16 {
            return;
        }
        let last = self.positions.read().get(&player).cloned();
        let Some(grid) = self.grid_for(player) else {
            if last.as_ref().map(|l| !l.precise).unwrap_or(false) {
                self.publish(player, None, Some(beat.clone()));
            }
            return;
        };
        let Some(last) = last.filter(|l| Arc::ptr_eq(&l.beat_grid, &grid)) else {
            return;
        };
        // Precise position packets already pin the playhead every ~30 ms. Snapping
        // to the beat grid on top of them jerked the waveform several times a
        // beat (and then the next precise packet pulled it back). Keep announcing
        // the beat for listeners; leave the milliseconds alone.
        if last.precise {
            self.position_update.deliver(&PositionUpdate {
                player,
                position: Some(last),
                beat: Some(beat.clone()),
            });
            return;
        }
        let beat_number = Self::beat_started(&last, &grid, beat.bpm);
        let new = TrackPosition {
            timestamp: beat.timestamp(),
            milliseconds: Self::time_of_beat(&grid, beat_number),
            beat_number,
            definitive: true,
            playing: true,
            pitch: pitch_to_multiplier(beat.pitch),
            reverse: false,
            beat_grid: grid,
            precise: false,
            from_beat: true,
        };
        self.publish(player, Some(new), Some(beat.clone()));
    }

    fn handle_precise(&self, p: &Arc<PrecisePosition>) {
        let player = p.device_number();
        let current = PreciseSample {
            timestamp: p.header.timestamp,
            milliseconds: i64::from(p.playback_position),
        };
        let previous = self.last_precise.lock().insert(player, current);
        let Some(grid) = self.grid_for(player) else {
            return;
        };
        let motion =
            previous.and_then(|prev| motion_between(prev, current, pitch_to_multiplier(p.pitch)));
        let status = self.virtual_cdj.latest_cdj_status(player);
        self.publish(
            player,
            Some(Self::precise_position(p, status.as_deref(), motion, grid)),
            None,
        );
    }

    /// The position a precise position packet reports. CDJ-3000s keep sending
    /// these every 30 ms while paused, so whether the player is moving can't be
    /// assumed (that made paused decks creep forward between packets and snap
    /// back on each one). `motion` is what the last two packets showed (see
    /// [`motion_between`]); when they don't settle it, the latest status does,
    /// as in Java's TimeFinder. Status packets report a pause up to about 70 ms
    /// late, and for that long the deck was drawn running on past the pause and
    /// then pulled back.
    fn precise_position(
        p: &PrecisePosition,
        status: Option<&CdjStatus>,
        motion: Option<(bool, bool)>,
        grid: Arc<BeatGrid>,
    ) -> TrackPosition {
        let ms = i64::from(p.playback_position);
        let (playing, reverse) = motion.unwrap_or_else(|| {
            (
                status.is_some_and(CdjStatus::is_playing),
                status.is_some_and(CdjStatus::is_playing_backwards),
            )
        });
        TrackPosition {
            timestamp: p.header.timestamp,
            milliseconds: ms,
            beat_number: grid.find_beat_at_time(ms.max(0) as u64),
            definitive: true,
            playing,
            pitch: pitch_to_multiplier(p.pitch),
            reverse,
            beat_grid: grid,
            precise: true,
            from_beat: false,
        }
    }

    /// Clear the precise flag so status packets drive the position again (used when
    /// a CDJ-3000 stops sending precise positions).
    pub fn forget(&self, player: u8) {
        self.positions.write().remove(&player);
    }

    #[doc(hidden)]
    pub fn me(&self) -> Option<Arc<TimeFinder>> {
        self.me.upgrade()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::{CdjStatusBuilder, TrackSourceSlot, TrackType, UpdateHeader};
    use crate::util::NEUTRAL_PITCH;
    use std::net::Ipv4Addr;

    const MS: u64 = 1_000_000;

    fn grid() -> Arc<BeatGrid> {
        Arc::new(BeatGrid::new(
            vec![1, 2, 3, 4],
            vec![12000; 4],
            vec![0, 500, 1000, 1500],
        ))
    }

    fn precise(at_ms: u32, received: u64) -> PrecisePosition {
        PrecisePosition {
            header: UpdateHeader {
                address: Ipv4Addr::LOCALHOST,
                timestamp: received,
                device_name: "CDJ-3000".into(),
                device_number: 2,
                bytes: vec![],
            },
            track_length: 300,
            playback_position: at_ms,
            pitch: NEUTRAL_PITCH,
            effective_bpm: 12000,
        }
    }

    fn status(playing: bool, reverse: bool) -> CdjStatus {
        CdjStatusBuilder {
            device_number: 2,
            track_source_player: 2,
            track_source_slot: TrackSourceSlot::UsbSlot,
            track_type: TrackType::Rekordbox,
            rekordbox_id: 42,
            beat_number: Some(2),
            playing,
            reverse,
            ..CdjStatusBuilder::default()
        }
        .build()
    }

    #[test]
    fn paused_cdj_3000_holds_still_between_precise_packets() {
        let paused = status(false, false);
        let pos =
            TimeFinder::precise_position(&precise(750, 1_000 * MS), Some(&paused), None, grid());
        assert!(!pos.playing);
        // 30 ms later, just before the next packet, it is still where it was.
        assert_eq!(pos.interpolate(1_030 * MS), 750);
    }

    #[test]
    fn playing_cdj_3000_moves_between_precise_packets() {
        let playing = status(true, false);
        let pos =
            TimeFinder::precise_position(&precise(750, 1_000 * MS), Some(&playing), None, grid());
        assert!(pos.playing && !pos.reverse);
        assert_eq!(pos.interpolate(1_030 * MS), 780);
    }

    #[test]
    fn reversing_cdj_3000_moves_backwards() {
        let reversing = status(true, true);
        let pos =
            TimeFinder::precise_position(&precise(750, 1_000 * MS), Some(&reversing), None, grid());
        assert!(pos.playing && pos.reverse);
        assert_eq!(pos.interpolate(1_030 * MS), 720);
    }

    fn sample(at_ms: u64, position: i64) -> PreciseSample {
        PreciseSample {
            timestamp: at_ms * MS,
            milliseconds: position,
        }
    }

    #[test]
    fn a_still_position_between_packets_means_stopped() {
        assert_eq!(
            motion_between(sample(1_000, 750), sample(1_030, 750), 1.0),
            Some((false, false))
        );
    }

    #[test]
    fn a_position_moving_at_pitch_means_playing() {
        // 30 ms at normal pitch → ~30 ms of track; status may still say paused.
        assert_eq!(
            motion_between(sample(1_000, 750), sample(1_030, 780), 1.0),
            Some((true, false))
        );
        assert_eq!(
            motion_between(sample(1_000, 750), sample(1_030, 720), 1.0),
            Some((true, true))
        );
    }

    #[test]
    fn a_jog_or_seek_leaves_playing_to_the_status() {
        // Far from the pitch-scaled travel: a jog wheel or needle search.
        assert_eq!(
            motion_between(sample(1_000, 750), sample(1_030, 650), 1.0),
            None
        );
        assert_eq!(
            motion_between(sample(1_000, 750), sample(1_030, 9_000), 1.0),
            None
        );
        // Only a couple of milliseconds: noise, not playback at this pitch.
        assert_eq!(
            motion_between(sample(1_000, 750), sample(1_030, 752), 1.0),
            None
        );
    }

    #[test]
    fn packets_too_close_or_far_apart_or_too_slow_settle_nothing() {
        assert_eq!(
            motion_between(sample(1_000, 750), sample(1_003, 750), 1.0),
            None
        );
        assert_eq!(
            motion_between(sample(1_000, 750), sample(1_400, 750), 1.0),
            None
        );
        assert_eq!(
            motion_between(sample(1_030, 750), sample(1_000, 750), 1.0),
            None
        );
        // At 5% speed a playing deck moves only 1.5 ms in 30 ms.
        assert_eq!(
            motion_between(sample(1_000, 750), sample(1_030, 750), 0.05),
            None
        );
    }

    #[test]
    fn a_start_seen_in_the_packets_beats_a_late_status() {
        let still_paused = status(false, false);
        let pos = TimeFinder::precise_position(
            &precise(780, 1_030 * MS),
            Some(&still_paused),
            Some((true, false)),
            grid(),
        );
        assert!(pos.playing && !pos.reverse);
        assert_eq!(pos.interpolate(1_060 * MS), 810);
    }

    #[test]
    fn a_stop_seen_in_the_packets_beats_a_late_status() {
        let still_playing = status(true, false);
        let pos = TimeFinder::precise_position(
            &precise(750, 1_030 * MS),
            Some(&still_playing),
            Some((false, false)),
            grid(),
        );
        assert!(!pos.playing);
        assert_eq!(pos.interpolate(1_060 * MS), 750);
    }

    #[test]
    fn precise_packet_without_status_is_not_assumed_playing() {
        let pos = TimeFinder::precise_position(&precise(750, 1_000 * MS), None, None, grid());
        assert!(!pos.playing);
        assert_eq!(pos.interpolate(1_500 * MS), 750);
        assert_eq!(pos.beat_number, 2);
    }

    /// A position worked out from status packets alone (as for a CDJ-2000NXS2)
    /// at `ms`, in `beat`, playing at normal speed.
    fn from_status(ms: i64, beat: i64) -> TrackPosition {
        TrackPosition {
            timestamp: 1_000 * MS,
            milliseconds: ms,
            beat_number: beat,
            definitive: false,
            playing: true,
            pitch: 1.0,
            reverse: false,
            beat_grid: grid(),
            precise: false,
            from_beat: false,
        }
    }

    /// The test grid's tempo, 120 BPM, as beat packets report it.
    const BPM: u32 = 12_000;

    #[test]
    fn a_deck_first_seen_playing_is_guessed_mid_beat() {
        assert_eq!(TimeFinder::mid_beat(&grid(), 2), 750);
        // Past the end of the grid, beats carry on at the last interval.
        assert_eq!(TimeFinder::mid_beat(&grid(), 4), 1_750);
    }

    #[test]
    fn the_next_beat_packet_moves_a_mid_beat_guess_on_to_the_next_beat() {
        // The status says beat 2 while playing, so the guess is mid-beat, and
        // the next beat packet starts beat 3 whenever it comes.
        let guess = from_status(TimeFinder::mid_beat(&grid(), 2), 2);
        assert_eq!(TimeFinder::beat_started(&guess, &grid(), BPM), 3);
        // From the start of the beat (Java's guess) the same packet was taken
        // for beat 2 again, leaving the deck drawn a whole beat behind.
        let start_guess = from_status(TimeFinder::time_of_beat(&grid(), 2), 2);
        assert_eq!(TimeFinder::beat_started(&start_guess, &grid(), BPM), 2);
    }

    #[test]
    fn a_beat_packet_starts_the_next_beat_unless_a_status_already_reported_it() {
        // Well into beat 2, the packet starts beat 3.
        assert_eq!(
            TimeFinder::beat_started(&from_status(900, 2), &grid(), BPM),
            3
        );
        // A status 20 ms into beat 3 arrived before beat 3's packet.
        assert_eq!(
            TimeFinder::beat_started(&from_status(1_020, 3), &grid(), BPM),
            3
        );
        // Never past the last beat of the grid.
        assert_eq!(
            TimeFinder::beat_started(&from_status(1_900, 4), &grid(), BPM),
            4
        );
    }

    #[test]
    fn looking_up_a_position_on_a_grid_with_beats_out_of_order_does_not_panic() {
        let device_finder =
            crate::device_finder::DeviceFinder::new(crate::network::NetworkConfig::default());
        let beat_finder = BeatFinder::new(device_finder.clone());
        let virtual_cdj = VirtualCdj::new(device_finder.clone(), beat_finder.clone());
        let metadata_finder = MetadataFinder::new(device_finder, virtual_cdj.clone());
        let finder = TimeFinder::new(&virtual_cdj, &beat_finder, metadata_finder);
        let mut pos = from_status(700, 2);
        pos.playing = false;
        pos.beat_grid = Arc::new(BeatGrid::new(
            vec![1, 2, 3, 4],
            vec![12000; 4],
            vec![0, 1000, 500, 1500],
        ));
        finder.positions.write().insert(2, pos);
        assert_eq!(finder.time_for(2), Some(700));
    }
}
