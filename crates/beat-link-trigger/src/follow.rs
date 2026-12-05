//! How the Ableton Link timeline follows the CDJs: the "follow modes" of
//! beat-carabiner 8.1 (`set-follow-mode`), ported from `beat_carabiner/core.clj`
//! and `beat_carabiner/math.clj`.
//!
//! In **Jump Only** mode (the original behavior) the Link timeline is jumped
//! whenever a beat is off by more than the jump threshold. In **Tempo if Close**
//! mode, jumps only happen for large divergences; smaller ones (judged by the
//! median of a rolling window of beats, to reject network jitter) are corrected
//! by briefly nudging the Link tempo, eased in and out with a raised-cosine ramp.
//!
//! The Tempo if Close algorithm was developed by Deep Symmetry in collaboration
//! with Gabriele Giletta, to improve synchronization during Meduza performances.
//!
//! Everything here is pure (time is passed in), so it can be tested without a
//! Carabiner connection; [`crate::carabiner`] drives it.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// The default jump threshold in Jump Only mode (beat-carabiner's `skew-tolerance`).
pub const JUMP_ONLY_THRESHOLD: f64 = 0.0166;
/// The default jump threshold in Tempo if Close mode.
pub const TEMPO_IF_CLOSE_THRESHOLD: f64 = 0.4;
/// How often a running adjustment updates the tempo.
pub const ADJUSTMENT_TICK: Duration = Duration::from_millis(10);

const MS_PER_MINUTE: f64 = 60_000.0;

/// How the Link timeline follows the CDJs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FollowMode {
    #[default]
    JumpOnly,
    TempoIfClose,
}

impl FollowMode {
    pub const ALL: [FollowMode; 2] = [FollowMode::JumpOnly, FollowMode::TempoIfClose];

    pub fn label(self) -> &'static str {
        match self {
            FollowMode::JumpOnly => "Jump Only",
            FollowMode::TempoIfClose => "Tempo if Close",
        }
    }

    /// The name used in expressions and beat-carabiner (`jump-only`, `tempo-if-close`).
    pub fn key(self) -> &'static str {
        match self {
            FollowMode::JumpOnly => "jump-only",
            FollowMode::TempoIfClose => "tempo-if-close",
        }
    }

    pub fn from_key(key: &str) -> Option<FollowMode> {
        match key.trim_start_matches(':').replace('_', "-").as_str() {
            "jump-only" => Some(FollowMode::JumpOnly),
            "tempo-if-close" => Some(FollowMode::TempoIfClose),
            _ => None,
        }
    }
}

/// The follow mode and its tuning parameters. As in the Ableton Sync Config show,
/// a separate jump threshold is remembered for each mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", default)]
pub struct FollowConfig {
    pub mode: FollowMode,
    /// Fraction of a beat the timelines may diverge before jumping, in Jump Only mode.
    pub jump_only_threshold: f64,
    /// Fraction of a beat the timelines may diverge before jumping, in Tempo if Close mode.
    pub tempo_if_close_threshold: f64,
    /// Milliseconds the median offset must reach before the tempo is nudged.
    pub tempo_ms_threshold: f64,
    /// How many recent beats the median is taken over.
    pub rolling_beats: usize,
    /// How long a nudge should take to bring the timelines together.
    pub convergence_ms: f64,
    /// How long to ease the tempo change in and out (0 for instant).
    pub ramp_ms: f64,
    /// Largest tempo change a nudge may make, as a fraction of the tempo.
    pub tempo_change_limit: f64,
    /// Log every beat's offsets and decisions at info level, for tuning.
    pub debug_beats: bool,
}

impl Default for FollowConfig {
    fn default() -> Self {
        FollowConfig {
            mode: FollowMode::JumpOnly,
            jump_only_threshold: JUMP_ONLY_THRESHOLD,
            tempo_if_close_threshold: TEMPO_IF_CLOSE_THRESHOLD,
            tempo_ms_threshold: 5.0,
            rolling_beats: 5,
            convergence_ms: 2000.0,
            ramp_ms: 500.0,
            tempo_change_limit: 0.02,
            debug_beats: false,
        }
    }
}

impl FollowConfig {
    /// The jump threshold for the current mode.
    pub fn jump_beat_threshold(&self) -> f64 {
        match self.mode {
            FollowMode::JumpOnly => self.jump_only_threshold,
            FollowMode::TempoIfClose => self.tempo_if_close_threshold,
        }
    }

    /// Check the parameters the way beat-carabiner's `validate-follow-mode-args` does.
    pub fn validate(&self) -> Result<(), String> {
        let t = self.jump_beat_threshold();
        if !(t > 0.0 && t < 0.5) {
            return Err("jump-beat-threshold must be greater than 0 and less than 0.5".into());
        }
        if self.mode != FollowMode::TempoIfClose {
            return Ok(());
        }
        if self.tempo_ms_threshold <= 0.0 {
            return Err("tempo-ms-threshold must be positive".into());
        }
        if self.rolling_beats == 0 {
            return Err("rolling-beats must be positive".into());
        }
        if self.convergence_ms < 200.0 {
            return Err("convergence-ms cannot be less than 200".into());
        }
        if self.ramp_ms < 100.0 && self.ramp_ms != 0.0 {
            return Err("ramp-ms must be at least 100 if it is not zero".into());
        }
        if self.ramp_ms > (self.convergence_ms / 2.0).floor() {
            return Err("ramp-ms can be no greater than half of convergence-ms".into());
        }
        if self.tempo_change_limit < 0.0001 {
            return Err("tempo-change-limit must be at least 0.0001".into());
        }
        Ok(())
    }
}

impl FollowConfig {
    /// A fresh configuration for a mode, as beat-carabiner's `set-follow-mode`
    /// builds one: defaults, except the jump thresholds already chosen.
    pub fn for_mode(&self, mode: FollowMode) -> FollowConfig {
        FollowConfig {
            mode,
            jump_only_threshold: self.jump_only_threshold,
            tempo_if_close_threshold: self.tempo_if_close_threshold,
            ..FollowConfig::default()
        }
    }

    /// Change named parameters (beat-carabiner's names, with `-` or `_`), like
    /// `adjust-follow-parameters`. `jump-beat-threshold` sets the current mode's.
    pub fn with_params(&self, params: &[(String, f64)]) -> Result<FollowConfig, String> {
        let mut c = self.clone();
        for (name, value) in params {
            let v = *value;
            match name.trim_start_matches(':').replace('_', "-").as_str() {
                "jump-beat-threshold" => match c.mode {
                    FollowMode::JumpOnly => c.jump_only_threshold = v,
                    FollowMode::TempoIfClose => c.tempo_if_close_threshold = v,
                },
                "tempo-ms-threshold" => c.tempo_ms_threshold = v,
                "rolling-beats" if v >= 1.0 => c.rolling_beats = v as usize,
                "rolling-beats" => return Err("rolling-beats must be positive".into()),
                "convergence-ms" => c.convergence_ms = v,
                "ramp-ms" => c.ramp_ms = v,
                "tempo-change-limit" => c.tempo_change_limit = v,
                "debug-beats" => c.debug_beats = v != 0.0,
                other => return Err(format!("Unknown follow parameter {other}")),
            }
        }
        c.validate()?;
        Ok(c)
    }

    /// The parameters in effect, by beat-carabiner's names.
    pub fn params(&self) -> Vec<(&'static str, f64)> {
        vec![
            ("jump-beat-threshold", self.jump_beat_threshold()),
            ("tempo-ms-threshold", self.tempo_ms_threshold),
            ("rolling-beats", self.rolling_beats as f64),
            ("convergence-ms", self.convergence_ms),
            ("ramp-ms", self.ramp_ms),
            ("tempo-change-limit", self.tempo_change_limit),
        ]
    }
}

// ---------------------------------------------------------------------------- math (beat_carabiner/math.clj)

/// The Link tempo that would remove `beat_skew` (fraction of a beat Link is
/// ahead, positive, or behind) over `convergence_ms`.
pub fn target_tempo(beat_skew: f64, tempo: f64, convergence_ms: f64) -> f64 {
    tempo - beat_skew / (convergence_ms / MS_PER_MINUTE)
}

/// The average tempo achieved over an adjustment, taking the ramps into account.
pub fn effective_tempo(current: f64, target: f64, convergence_ms: f64, ramp_ms: f64, ending: f64) -> f64 {
    if ramp_ms == 0.0 {
        return target;
    }
    let r = ramp_ms / convergence_ms;
    let u = 1.0 - 2.0 * r;
    r * (current + target) / 2.0 + u * target + r * (target + ending) / 2.0
}

/// The inverse of [`effective_tempo`]: the target tempo whose effective tempo,
/// with ramps, is `effective`.
pub fn adjusted_target_tempo(current: f64, effective: f64, convergence_ms: f64, ramp_ms: f64, ending: f64) -> f64 {
    (2.0 * effective * convergence_ms - ramp_ms * current - ramp_ms * ending) / (2.0 * (convergence_ms - ramp_ms))
}

const EPSILON: f64 = 0.000000001;

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < EPSILON
}

/// Whether `target` is within `limit` (a fraction) of `current`.
pub fn tempo_within_limit(current: f64, target: f64, limit: f64) -> bool {
    let distance = (1.0 - target / current).abs();
    distance < limit || close(distance, limit)
}

/// The closest legal tempo difference to the one we wanted.
pub fn limited_tempo_difference(current: f64, target: f64, limit: f64) -> f64 {
    if target > current {
        current * (1.0 + limit) - current
    } else {
        current * (1.0 - limit) - current
    }
}

/// Beats gained or lost by running `tempo_difference` faster for `ms`.
pub fn beat_difference(tempo_difference: f64, ms: f64) -> f64 {
    tempo_difference * (ms / MS_PER_MINUTE)
}

/// How long convergence takes when the tempo change is capped.
pub fn convergence_time(beat_skew: f64, tempo_difference: f64, ramp_ms: f64, starting_difference: f64) -> f64 {
    let ramp_in = beat_difference((starting_difference + tempo_difference) / 2.0, ramp_ms);
    let ramp_out = beat_difference(tempo_difference / 2.0, ramp_ms);
    let remaining_skew = beat_skew + ramp_in + ramp_out;
    let remaining_minutes = remaining_skew / tempo_difference;
    ramp_ms * 2.0 + remaining_minutes.abs() * MS_PER_MINUTE
}

/// A raised-cosine ramp from `start` to `end`.
pub fn ramp(start: f64, end: f64, fraction: f64) -> f64 {
    let scale = 1.0 - (fraction * std::f64::consts::PI).cos();
    start + (end - start) * scale * 0.5
}

/// The tempo difference to use `elapsed_ms` into an adjustment.
pub fn current_tempo_difference(elapsed_ms: f64, convergence_ms: f64, ramp_ms: f64, tempo_difference: f64, starting_difference: f64) -> f64 {
    if ramp_ms == 0.0 {
        return tempo_difference;
    }
    let remaining = convergence_ms - elapsed_ms;
    if elapsed_ms < ramp_ms {
        ramp(starting_difference, tempo_difference, elapsed_ms / ramp_ms)
    } else if remaining < ramp_ms {
        ramp(0.0, tempo_difference, remaining / ramp_ms)
    } else {
        tempo_difference
    }
}

pub fn beat_skew_to_offset_ms(beat_skew: f64, tempo: f64) -> f64 {
    (MS_PER_MINUTE * (beat_skew / tempo)).round()
}

pub fn offset_ms_to_beat_skew(offset_ms: f64, tempo: f64) -> f64 {
    offset_ms / (MS_PER_MINUTE / tempo)
}

/// How far one beat was from where it should have been.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Offset {
    pub offset_ms: f64,
    pub beat_skew: f64,
    /// The Link tempo when the beat arrived.
    pub tempo: f64,
    /// If an adjustment was underway, the milliseconds it still had to correct.
    pub adjust_ms: Option<f64>,
}

impl Offset {
    pub fn effective(&self) -> f64 {
        self.offset_ms + self.adjust_ms.unwrap_or(0.0)
    }

    fn outlier(&self, threshold_ms: f64) -> bool {
        self.effective().abs() > threshold_ms
    }

    fn describe(&self) -> String {
        match self.adjust_ms {
            Some(a) => format!("{}{}{}={}", self.offset_ms, if a >= 0.0 { "+" } else { "" }, a, self.effective()),
            None => format!("{}", self.offset_ms),
        }
    }
}

/// The median offset (by effective offset), averaging the middle two when even.
pub fn median(offsets: &[Offset]) -> Option<Offset> {
    if offsets.is_empty() {
        return None;
    }
    let mut sorted = offsets.to_vec();
    sorted.sort_by(|a, b| a.effective().total_cmp(&b.effective()));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        return Some(sorted[mid]);
    }
    let (lo, hi) = (sorted[mid - 1], sorted[mid]);
    let adjust_ms = match (lo.adjust_ms, hi.adjust_ms) {
        (None, None) => None,
        (a, b) => Some((a.unwrap_or(0.0) + b.unwrap_or(0.0)) / 2.0),
    };
    Some(Offset {
        offset_ms: (lo.offset_ms + hi.offset_ms) / 2.0,
        beat_skew: (lo.beat_skew + hi.beat_skew) / 2.0,
        tempo: (lo.tempo + hi.tempo) / 2.0,
        adjust_ms,
    })
}

/// How far the adjustment for `median` needs to go, allowing for what an
/// in-progress adjustment (seen in the latest offset) still has to do.
pub fn adjustment_offset(median: &Offset, latest: &Offset) -> f64 {
    median.effective() - latest.adjust_ms.unwrap_or(0.0)
}

// ---------------------------------------------------------------------------- follow state

/// A tempo nudge in progress.
#[derive(Debug, Clone, PartialEq)]
pub struct Adjustment {
    pub id: u64,
    pub began: Instant,
    pub convergence_ms: f64,
    pub ramp_ms: f64,
    /// The tempo difference ramped to.
    pub target_delta: f64,
    /// The difference in effect when this adjustment took over from another.
    pub starting_delta: f64,
    /// The difference in effect now (added to the target tempo).
    pub tempo_delta: f64,
    /// The milliseconds this adjustment is meant to correct.
    pub offset_ms: f64,
}

impl Adjustment {
    fn elapsed_ms(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.began).as_secs_f64() * 1000.0
    }

    pub fn finished(&self, now: Instant) -> bool {
        self.elapsed_ms(now) >= self.convergence_ms
    }

    /// Whether `now` falls within the ramp-in or ramp-out period.
    pub fn ramping(&self, now: Instant) -> bool {
        let e = self.elapsed_ms(now);
        e <= self.ramp_ms || e >= self.convergence_ms - self.ramp_ms
    }

    /// Update `tempo_delta` for the current time.
    pub fn tick(&mut self, now: Instant) {
        self.tempo_delta = current_tempo_difference(self.elapsed_ms(now), self.convergence_ms, self.ramp_ms, self.target_delta, self.starting_delta);
    }

    /// The milliseconds still to be corrected, linearized between the ramps
    /// (beat-carabiner's `adjustment-offsets`).
    fn remaining_ms(&self, now: Instant, ramp_ms: f64) -> f64 {
        let remaining = self.convergence_ms - self.elapsed_ms(now);
        let fraction = ((remaining - ramp_ms / 2.0) / (self.convergence_ms - ramp_ms)).clamp(0.0, 1.0);
        -(self.offset_ms * fraction).round()
    }
}

/// What to do about a beat.
#[derive(Debug, Clone, PartialEq)]
pub enum BeatAction {
    /// Leave things alone.
    Nothing,
    /// Jump the Link timeline (any adjustment has been canceled).
    Jump,
    /// A new adjustment has started (replacing any earlier one).
    Adjust(Adjustment),
}

/// The rolling record of beat offsets and any adjustment underway.
#[derive(Debug, Default)]
pub struct FollowState {
    offsets: VecDeque<Offset>,
    pub adjustment: Option<Adjustment>,
    next_id: u64,
}

impl FollowState {
    /// The tempo difference to add to the target tempo right now.
    pub fn tempo_delta(&self) -> f64 {
        self.adjustment.as_ref().map(|a| a.tempo_delta).unwrap_or(0.0)
    }

    pub fn offsets(&self) -> Vec<Offset> {
        self.offsets.iter().copied().collect()
    }

    /// Cancel any adjustment (or only the one with `id`); returns whether one ended.
    pub fn cancel(&mut self, id: Option<u64>) -> bool {
        match (&self.adjustment, id) {
            (Some(a), Some(id)) if a.id != id => false,
            (Some(_), _) => {
                self.adjustment = None;
                true
            }
            (None, _) => false,
        }
    }

    /// Forget everything (after changing mode).
    pub fn reset(&mut self) {
        self.offsets.clear();
        self.adjustment = None;
    }

    /// Keep only the newest `capacity` offsets (after changing rolling-beats).
    pub fn trim(&mut self, capacity: usize) {
        while self.offsets.len() > capacity {
            self.offsets.pop_front();
        }
    }

    /// Decide what to do about a beat that Link places `beat_skew` beats away
    /// from the CDJs (`multi_beat` if it is on the wrong beat of the bar
    /// entirely), when the Link tempo is `link_tempo`. Port of
    /// `handle-beat-at-time` and `start-adjustment`.
    pub fn on_beat(&mut self, config: &FollowConfig, beat_skew: f64, multi_beat: bool, link_tempo: f64, now: Instant, raw_beat: i64) -> BeatAction {
        let offset_ms = beat_skew_to_offset_ms(beat_skew, link_tempo);
        if beat_skew.abs() > config.jump_beat_threshold() || multi_beat {
            log::info!("Jumping Link timeline: raw beat {raw_beat}, beat skew {beat_skew:.5}, {offset_ms} ms, multi-beat? {multi_beat}");
            self.cancel(None);
            self.offsets.clear(); // Historic offsets are meaningless after a jump.
            return BeatAction::Jump;
        }
        if config.mode != FollowMode::TempoIfClose {
            return BeatAction::Nothing;
        }
        let adjust_ms = self.adjustment.as_ref().map(|a| a.remaining_ms(now, config.ramp_ms));
        self.offsets.push_back(Offset { offset_ms, beat_skew, tempo: link_tempo, adjust_ms });
        self.trim(config.rolling_beats.max(1));
        let offsets = self.offsets();
        let log_level = if config.debug_beats { log::Level::Info } else { log::Level::Debug };
        let threshold = config.tempo_ms_threshold;
        log::log!(
            log_level,
            "tempo-if-close raw beat {raw_beat}, offsets [{}], too far: {}",
            offsets.iter().map(Offset::describe).collect::<Vec<_>>().join(", "),
            offsets.iter().filter(|o| o.outlier(threshold)).count()
        );
        if offsets.len() < config.rolling_beats {
            log::log!(log_level, "tempo-if-close median n/a, need {} beats, have {}; adjusting? {}", config.rolling_beats, offsets.len(), self.adjustment.is_some());
            return BeatAction::Nothing;
        }
        let med = median(&offsets).expect("offsets are not empty");
        let adjust = med.outlier(threshold);
        log::log!(log_level, "tempo-if-close median {}, should adjust? {adjust}, already adjusting? {}", med.describe(), self.adjustment.is_some());
        if !adjust {
            return BeatAction::Nothing;
        }
        let latest = *offsets.last().expect("offsets are not empty");
        let median_skew = offset_ms_to_beat_skew(adjustment_offset(&med, &latest), med.tempo);
        let adjustment = self.start_adjustment(config, median_skew, link_tempo, now);
        BeatAction::Adjust(adjustment)
    }

    fn start_adjustment(&mut self, config: &FollowConfig, beat_skew: f64, link_tempo: f64, now: Instant) -> Adjustment {
        let starting_delta = self.tempo_delta();
        let original = link_tempo - starting_delta;
        let (convergence_ms, ramp_ms) = (config.convergence_ms, config.ramp_ms);
        let target = target_tempo(beat_skew, original, convergence_ms);
        let adjusted = adjusted_target_tempo(link_tempo, target, convergence_ms, ramp_ms, original);
        let offset_ms = beat_skew_to_offset_ms(beat_skew, link_tempo);
        let (target_delta, convergence_ms) = if tempo_within_limit(original, adjusted, config.tempo_change_limit) {
            (adjusted - original, convergence_ms)
        } else {
            let delta = limited_tempo_difference(original, adjusted, config.tempo_change_limit);
            (delta, convergence_time(beat_skew, delta, ramp_ms, starting_delta))
        };
        self.next_id += 1;
        let adjustment = Adjustment {
            id: self.next_id,
            began: now,
            convergence_ms,
            ramp_ms,
            target_delta,
            starting_delta,
            tempo_delta: starting_delta,
            offset_ms,
        };
        log::info!(
            "Starting Link tempo adjustment {}: tempo delta {target_delta:.5}, starting delta {starting_delta:.5}, convergence {convergence_ms:.0} ms, ramp {ramp_ms} ms, offset {offset_ms} ms",
            adjustment.id
        );
        self.adjustment = Some(adjustment.clone());
        self.offsets.clear(); // Beats before this adjustment are no longer meaningful.
        adjustment
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from beat-carabiner's test/beat_carabiner/math_test.clj.

    #[test]
    fn target_tempo_math() {
        assert!(close(target_tempo(-0.2, 120.0, 60000.0), 120.2));
        assert!(close(target_tempo(0.2, 120.0, 1000.0), 108.0));
        assert!(close(target_tempo(-0.3, 100.0, 3000.0), 106.0));
    }

    #[test]
    fn effective_tempo_math() {
        assert_eq!(effective_tempo(128.0, 130.0, 2000.0, 0.0, 128.0), 130.0);
        assert!(close(effective_tempo(128.0, 130.0, 2000.0, 1000.0, 128.0), 129.0));
        assert!(close(effective_tempo(130.0, 130.0, 2000.0, 1000.0, 128.0), 129.5));
        assert!(close(effective_tempo(128.0, 132.0, 10000.0, 500.0, 128.0), 131.8));
    }

    fn reversible(current: f64, target: f64, convergence: f64, ramp: f64, ending: f64) {
        let adjusted = adjusted_target_tempo(current, target, convergence, ramp, ending);
        assert!(close(target, effective_tempo(current, adjusted, convergence, ramp, ending)));
    }

    #[test]
    fn adjusted_target_tempo_math() {
        // 30 ms at 2000 ms convergence with 500 ms ramps is right at a 2% change.
        for tempo in [1.0, 37.5, 100.0, 128.0, 140.9] {
            let skew = -(tempo / 2000.0);
            let target = target_tempo(skew, tempo, 2000.0);
            assert!(close(1.02 * tempo, adjusted_target_tempo(tempo, target, 2000.0, 500.0, tempo)));
        }
        reversible(128.0, 130.0, 2000.0, 0.0, 128.0);
        reversible(128.0, 130.0, 2000.0, 1000.0, 128.0);
        reversible(130.0, 130.0, 2000.0, 1000.0, 128.0);
        reversible(128.0, 132.0, 10000.0, 500.0, 128.0);
    }

    #[test]
    fn tempo_limits() {
        assert!(tempo_within_limit(100.0, 102.0, 0.02));
        assert!(!tempo_within_limit(100.0, 102.01, 0.02));
        assert!(tempo_within_limit(100.0, 98.0, 0.02));
        assert!(!tempo_within_limit(100.0, 97.999, 0.02));
        assert!(close(limited_tempo_difference(100.0, 110.0, 0.02), 2.0));
        assert!(close(limited_tempo_difference(100.0, 90.0, 0.03), -3.0));
    }

    #[test]
    fn beat_difference_math() {
        assert!(close(beat_difference(128.0 - 120.0, 30000.0), 4.0));
        assert!(close(beat_difference(115.0 - 120.0, 6000.0), -0.5));
    }

    #[test]
    fn convergence_time_math() {
        assert!(close(convergence_time(-0.05, 102.0 - 100.0, 500.0, 0.0), 2000.0));
        assert!(close(convergence_time(0.05, 98.0 - 100.0, 500.0, 0.0), 2000.0));
        assert!(close(convergence_time(-0.06, 102.0 - 100.0, 500.0, 0.0), 2300.0));
        assert!(close(convergence_time(0.1, 97.0 - 100.0, 500.0, 0.0), 2500.0));
        assert!(close(convergence_time(0.1, 97.0 - 100.0, 500.0, -3.0), 2250.0));
        assert!((convergence_time(-0.4, 122.4 - 120.0, 500.0, 0.0) - 10500.0).abs() < 1e-6);
        assert!((convergence_time(0.4, 117.6 - 120.0, 500.0, 0.0) - 10500.0).abs() < 1e-6);
        assert!((convergence_time(-0.4, 123.624 - 120.0, 500.0, 1.2) - 7039.7350993378).abs() < 1e-6);
    }

    #[test]
    fn ramp_shape() {
        assert_eq!(ramp(120.0, 128.0, 0.0), 120.0);
        assert_eq!(ramp(120.0, 128.0, 1.0), 128.0);
        assert!(close(ramp(120.0, 128.0, 0.5), 124.0));
        assert!((ramp(120.0, 128.0, 0.25) - 121.171572875).abs() < 1e-8);
        assert!((ramp(120.0, 128.0, 0.75) - 126.828427124).abs() < 1e-8);
    }

    #[test]
    fn tempo_difference_over_time() {
        let (ramp_ms, conv) = (500.0, 3000.0);
        let d = |elapsed: f64, start: f64| current_tempo_difference(elapsed, conv, ramp_ms, 0.3, start);
        assert_eq!(d(0.0, 0.0), 0.0);
        assert_eq!(d(0.0, -0.1), -0.1);
        assert!(close(d(250.0, 0.0), 0.15));
        assert!(close(d(250.0, -0.1), 0.1));
        for e in [500.0, 1500.0, 2500.0] {
            assert_eq!(d(e, 0.0), 0.3);
            assert_eq!(d(e, -0.1), 0.3);
        }
        assert!(close(d(2750.0, 0.0), 0.15));
        assert!(close(d(2750.0, -0.1), 0.15));
        assert_eq!(d(3000.0, 0.0), 0.0);
        // No ramping: always the full difference.
        for e in [0.0, 250.0, 1500.0, 2750.0] {
            assert_eq!(current_tempo_difference(e, conv, 0.0, 0.3, -0.1), 0.3);
        }
    }

    #[test]
    fn median_of_offsets() {
        let o = |ms: f64| Offset { offset_ms: ms, beat_skew: 0.0, tempo: 120.0, adjust_ms: None };
        assert_eq!(median(&[o(3.0), o(-9.0), o(7.0)]).unwrap().offset_ms, 3.0);
        assert_eq!(median(&[o(4.0), o(-9.0), o(8.0), o(30.0)]).unwrap().offset_ms, 6.0);
        // Ordering uses the effective offset, including adjustment still to come.
        let adjusting = Offset { offset_ms: 10.0, adjust_ms: Some(-8.0), ..o(0.0) };
        assert_eq!(median(&[o(5.0), adjusting, o(6.0)]).unwrap().offset_ms, 5.0);
        assert!(median(&[]).is_none());
    }

    #[test]
    fn config_validation() {
        let mut c = FollowConfig { mode: FollowMode::TempoIfClose, ..Default::default() };
        assert!(c.validate().is_ok());
        c.ramp_ms = 50.0;
        assert!(c.validate().is_err());
        c.ramp_ms = 0.0;
        assert!(c.validate().is_ok());
        c.ramp_ms = 1001.0;
        assert!(c.validate().is_err());
        c.ramp_ms = 500.0;
        c.convergence_ms = 100.0;
        assert!(c.validate().is_err());
        assert_eq!(FollowMode::from_key(":tempo-if-close"), Some(FollowMode::TempoIfClose));
        assert_eq!(FollowMode::from_key("jump_only"), Some(FollowMode::JumpOnly));
    }

    #[test]
    fn params_by_name() {
        let c = FollowConfig::default().for_mode(FollowMode::TempoIfClose);
        assert_eq!(c.jump_beat_threshold(), TEMPO_IF_CLOSE_THRESHOLD);
        let c = c.with_params(&[("jump_beat_threshold".into(), 0.3), (":convergence-ms".into(), 3000.0)]).unwrap();
        assert_eq!(c.tempo_if_close_threshold, 0.3);
        assert_eq!(c.jump_only_threshold, JUMP_ONLY_THRESHOLD);
        assert_eq!(c.convergence_ms, 3000.0);
        assert!(c.with_params(&[("nope".into(), 1.0)]).is_err());
        assert!(c.with_params(&[("ramp-ms".into(), 50.0)]).is_err());
        assert_eq!(c.for_mode(FollowMode::JumpOnly).jump_beat_threshold(), JUMP_ONLY_THRESHOLD);
        assert_eq!(c.for_mode(FollowMode::TempoIfClose).tempo_if_close_threshold, 0.3, "per-mode thresholds are remembered");
    }

    fn skew_for_ms(ms: f64, tempo: f64) -> f64 {
        offset_ms_to_beat_skew(ms, tempo)
    }

    #[test]
    fn jump_only_never_nudges() {
        let config = FollowConfig::default();
        let mut s = FollowState::default();
        let now = Instant::now();
        assert_eq!(s.on_beat(&config, 0.01, false, 120.0, now, 1), BeatAction::Nothing);
        assert_eq!(s.on_beat(&config, 0.02, false, 120.0, now, 2), BeatAction::Jump);
        assert_eq!(s.on_beat(&config, 0.0, true, 120.0, now, 3), BeatAction::Jump);
        assert!(s.offsets().is_empty());
    }

    #[test]
    fn tempo_if_close_nudges_after_enough_beats() {
        let config = FollowConfig { mode: FollowMode::TempoIfClose, ..Default::default() };
        let mut s = FollowState::default();
        let t0 = Instant::now();
        // Link is 20 ms ahead on every beat: under the 40% jump threshold.
        let skew = skew_for_ms(20.0, 120.0);
        for i in 0..4 {
            assert_eq!(s.on_beat(&config, skew, false, 120.0, t0, i), BeatAction::Nothing, "beat {i}: not enough beats yet");
        }
        let BeatAction::Adjust(a) = s.on_beat(&config, skew, false, 120.0, t0, 4) else { panic!("expected an adjustment") };
        assert_eq!(a.offset_ms, 20.0);
        // Link is ahead, so it must slow down, by 20 ms over 2 s: 1% at 120 BPM, within the 2% limit.
        assert!(a.target_delta < 0.0);
        assert!(close(a.convergence_ms, 2000.0));
        let effective = effective_tempo(120.0, 120.0 + a.target_delta, 2000.0, 500.0, 120.0);
        assert!(close(effective, target_tempo(skew, 120.0, 2000.0)));
        assert!(s.offsets().is_empty(), "offsets restart after starting an adjustment");

        // The delta ramps in, holds, ramps out, and the adjustment then ends.
        let mut adj = s.adjustment.clone().unwrap();
        adj.tick(t0 + Duration::from_millis(250));
        assert!(adj.tempo_delta < 0.0 && adj.tempo_delta > a.target_delta);
        adj.tick(t0 + Duration::from_millis(1000));
        assert!(close(adj.tempo_delta, a.target_delta));
        assert!(adj.finished(t0 + Duration::from_millis(2000)));
        assert!(s.cancel(Some(a.id)));
        assert_eq!(s.tempo_delta(), 0.0);
    }

    #[test]
    fn tempo_if_close_ignores_jitter_and_small_offsets() {
        let config = FollowConfig { mode: FollowMode::TempoIfClose, ..Default::default() };
        let mut s = FollowState::default();
        let now = Instant::now();
        // One wild beat among good ones doesn't move the median.
        for (i, ms) in [1.0, -2.0, 30.0, 2.0, 0.0, -1.0].iter().enumerate() {
            assert_eq!(s.on_beat(&config, skew_for_ms(*ms, 128.0), false, 128.0, now, i as i64), BeatAction::Nothing);
        }
        // Large divergence still jumps.
        assert_eq!(s.on_beat(&config, 0.45, false, 128.0, now, 9), BeatAction::Jump);
    }

    #[test]
    fn big_offsets_are_limited_and_take_longer() {
        let config = FollowConfig { mode: FollowMode::TempoIfClose, rolling_beats: 3, ..Default::default() };
        let mut s = FollowState::default();
        let now = Instant::now();
        // 150 ms behind at 120 BPM is 0.3 beats: too much for 2% in 2 s.
        let skew = skew_for_ms(-150.0, 120.0);
        s.on_beat(&config, skew, false, 120.0, now, 1);
        s.on_beat(&config, skew, false, 120.0, now, 2);
        let BeatAction::Adjust(a) = s.on_beat(&config, skew, false, 120.0, now, 3) else { panic!("expected an adjustment") };
        assert!(close(a.target_delta, 2.4), "capped at +2%");
        assert!(a.convergence_ms > 2000.0);
        assert!(close(a.convergence_ms, convergence_time(skew, 2.4, 500.0, 0.0)));
    }

    #[test]
    fn new_adjustment_takes_over_from_old() {
        let config = FollowConfig { mode: FollowMode::TempoIfClose, rolling_beats: 1, ..Default::default() };
        let mut s = FollowState::default();
        let t0 = Instant::now();
        let BeatAction::Adjust(first) = s.on_beat(&config, skew_for_ms(20.0, 120.0), false, 120.0, t0, 1) else { panic!() };
        if let Some(a) = s.adjustment.as_mut() {
            a.tick(t0 + Duration::from_millis(1000));
        }
        let delta = s.tempo_delta();
        assert!(delta < 0.0);
        // Link is still reported 20 ms ahead. Half of the first correction is still
        // to come, but canceling it forfeits that, so the new one covers all 20 ms.
        let link_tempo = 120.0 + delta;
        let BeatAction::Adjust(second) = s.on_beat(&config, skew_for_ms(20.0, link_tempo), false, link_tempo, t0 + Duration::from_millis(1000), 2) else { panic!() };
        assert_ne!(first.id, second.id);
        assert_eq!(second.starting_delta, delta);
        assert!((second.offset_ms - 20.0).abs() <= 1.0, "offset {}", second.offset_ms);
    }
}
