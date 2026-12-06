//! Where a playing deck is drawn: where its player will be when the frame now
//! being built reaches the screen, not where it was when building began.
//!
//! A frame is seen a couple of display refreshes after it is built: it waits
//! for the next refresh, then the window server composites it. Drawn at the
//! position read while building, the waveforms, playheads and time readouts all
//! trailed the players' own screens by that much. So each playing deck's
//! position is carried forward by an estimate of that delay, at its pitch, the
//! way the TimeFinder carries positions forward between packets, and the few
//! milliseconds each new packet corrects it by are blended in rather than
//! jumped ([`settle`]). Paused decks stay exactly where they are.
//!
//! Everything else that follows the music is kept in step with that drawn
//! position: beat and bar counters are counted from it ([`beat_at`]), and the
//! window repaints the moment a player moves rather than at its next idle
//! refresh ([`repaint_when_players_move`]).

use crate::app::App;
use crate::overlay::DeviceInfo;
use beat_link::clock::monotonic_nanos;
use beat_link::data::BeatGrid;
use beat_link::util::pitch_to_multiplier;
use beat_link::{CdjStatus, TrackData};
use eframe::egui;
use std::ops::RangeInclusive;
use std::time::Duration;

/// Refreshes between building a frame and seeing it: one waiting for the
/// display (the window keeps one frame in flight, see `glass`), and one for the
/// window server to composite it.
const REFRESHES_TO_SCREEN: f32 = 2.0;
/// The frame intervals believed, in seconds: 240 Hz down to 24 Hz.
const FRAME_INTERVALS: RangeInclusive<f32> = 1.0 / 240.0..=1.0 / 24.0;
/// How much of each new frame interval goes into the estimate. Small, so the
/// estimate (and with it every playhead) does not jitter with frame timing.
const SMOOTHING: f32 = 0.05;
/// Assumed until frames have been timed.
const DEFAULT_INTERVAL: f32 = 1.0 / 60.0;

/// The name the app gives virtual decks (see `App::devices`).
const VIRTUAL_NAME: &str = "Simulated CDJ";

/// Repaint the moment a player turns up somewhere new: it starts or stops,
/// jumps to a cue, is scrubbed or searched while paused, or loads a track.
///
/// While every deck is paused the window repaints only a few times a second,
/// so without this a jog wheel or needle search on a paused deck moved its
/// waveform here in steps of up to 120 ms, and a deck starting to play sat
/// still for as long before its waveform began to scroll. The TimeFinder
/// reports only moves it did not predict, so a paused deck that stays put
/// costs nothing, and a playing one is repainted every frame anyway.
pub fn repaint_when_players_move(app: &App, ctx: &egui::Context) {
    let repaint = ctx.clone();
    app.link
        .time_finder
        .position_update
        .add(move |_| repaint.request_repaint());
    let repaint = ctx.clone();
    app.link
        .metadata_finder
        .track_update
        .add(move |_| repaint.request_repaint());
}

/// The smoothed interval between frames of one viewport.
#[derive(Clone, Copy)]
struct FrameClock {
    interval: f32,
    /// The pass this was last updated in, so asking twice in a pass counts once.
    pass: u64,
}

/// How long from now until the frame being built is on screen, judged from
/// the current viewport's frame rate.
pub fn lead(ctx: &egui::Context) -> Duration {
    let pass = ctx.cumulative_pass_nr();
    let dt = ctx.input(|i| i.stable_dt);
    let id = egui::Id::new("playhead-frame-clock").with(ctx.viewport_id());
    let clock = ctx.data_mut(|d| {
        let clock = d.get_temp_mut_or_insert_with(id, || FrameClock {
            interval: DEFAULT_INTERVAL,
            pass,
        });
        if clock.pass != pass {
            *clock = FrameClock {
                interval: smoothed(clock.interval, dt),
                pass,
            };
        }
        *clock
    });
    Duration::from_secs_f32(clock.interval * REFRESHES_TO_SCREEN)
}

/// The frame interval estimate after a frame `dt` seconds long.
fn smoothed(interval: f32, dt: f32) -> f32 {
    if !dt.is_finite() {
        return interval;
    }
    let dt = dt.clamp(*FRAME_INTERVALS.start(), *FRAME_INTERVALS.end());
    interval + (dt - interval) * SMOOTHING
}

/// How a player is moving through its track.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Motion {
    playing: bool,
    /// Playback speed, 1.0 at normal pitch.
    speed: f64,
    reverse: bool,
}

/// Move `info`'s position on to where its player will be `lead` from now,
/// and settle it into the deck's motion so far (see [`settle`]). Real players
/// move the way the TimeFinder's latest update says they do, so this continues
/// exactly what `TimeFinder::time_for` worked out; virtual decks the way their
/// status says. A deck drawn twice in a frame (on the decks and on the CDJ
/// Screens) is drawn at the same place both times.
pub fn carry_forward(ctx: &egui::Context, app: &App, info: &mut DeviceInfo, lead: Duration) {
    let Some(ms) = info.position_ms else { return };
    let motion = if info.name == VIRTUAL_NAME {
        info.status.as_deref().map(|s| Motion {
            playing: s.is_playing(),
            speed: pitch_to_multiplier(s.pitch),
            reverse: s.is_playing_backwards(),
        })
    } else {
        app.link
            .time_finder
            .latest_position_for(info.number)
            .map(|p| Motion {
                playing: p.playing,
                speed: p.pitch,
                reverse: p.reverse,
            })
    };
    let Some(motion) = motion else { return };
    let target = carried(ms, motion, lead);
    let pass = ctx.cumulative_pass_nr_for(egui::ViewportId::ROOT);
    let id = egui::Id::new("playhead-drawn").with(info.number);
    let drawn = ctx.data_mut(|d| {
        let last = d.get_temp::<Drawn>(id);
        let drawn = match last {
            Some(last) if last.pass == pass => last,
            _ => {
                let drawn = settle(last, target, motion, monotonic_nanos(), pass);
                trace::line(format_args!(
                    "D {} {} target={target} drawn={:.1} lead_ms={:.1} playing={}",
                    drawn.at,
                    info.number,
                    drawn.ms,
                    lead.as_secs_f64() * 1000.0,
                    motion.playing
                ));
                drawn
            }
        };
        d.insert_temp(id, drawn);
        drawn
    });
    info.position_ms = Some(drawn.ms.round() as i64);
}

/// TEMPORARY diagnostics: when `BLT_TRACE_DRAWN` names a file, where each deck
/// is drawn in each frame is written there, to compare with the TimeFinder's
/// `BLT_TRACE_POSITIONS` trace (same clock). Remove once the waveform timing
/// has been checked against the players.
mod trace {
    use parking_lot::Mutex;
    use std::io::Write;
    use std::sync::OnceLock;

    static OUT: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();

    pub fn line(args: std::fmt::Arguments) {
        let out = OUT.get_or_init(|| {
            std::env::var_os("BLT_TRACE_DRAWN")
                .and_then(|p| std::fs::File::create(p).ok())
                .map(Mutex::new)
        });
        if let Some(f) = out {
            let _ = writeln!(f.lock(), "{args}");
        }
    }
}

/// How long a small correction takes to blend in: the time constant, in seconds.
const BLEND_S: f64 = 0.05;
/// A difference bigger than this, in milliseconds, is the player really going
/// somewhere else (a cue, a loop, a needle search), and is drawn at once.
const JUMP_MS: f64 = 80.0;
/// A deck not drawn for this long, in nanoseconds, starts afresh.
const STALE_NS: u64 = 250_000_000;

/// Where a deck was last drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawn {
    ms: f64,
    /// When, on the monotonic clock the TimeFinder uses.
    at: u64,
    /// The main window's pass it was drawn in.
    pass: u64,
}

/// Where to draw a deck whose player is at `target`, given where it was last
/// drawn. A playing deck carries on smoothly from there at its speed, and small
/// differences from `target` blend in over [`BLEND_S`]: every precise position
/// packet, and every beat packet (which puts the position on the beat grid
/// until the next precise packet puts it back), corrects the position by a few
/// milliseconds, and drawn as they came those corrections made the waveforms
/// twitch several times a beat. Real jumps, paused decks and decks just come
/// back into view are drawn exactly where they are.
fn settle(last: Option<Drawn>, target: i64, motion: Motion, now: u64, pass: u64) -> Drawn {
    let exact = Drawn {
        ms: target as f64,
        at: now,
        pass,
    };
    let Some(last) = last.filter(|_| motion.playing) else {
        return exact;
    };
    let elapsed = now.saturating_sub(last.at);
    if elapsed == 0 || elapsed > STALE_NS {
        return exact;
    }
    let elapsed_s = elapsed as f64 / 1e9;
    let travel = motion.speed * elapsed_s * 1000.0;
    let carried_on = if motion.reverse {
        last.ms - travel
    } else {
        last.ms + travel
    };
    let error = target as f64 - carried_on;
    if error.abs() > JUMP_MS {
        return exact;
    }
    let ms = carried_on + error * (1.0 - (-elapsed_s / BLEND_S).exp());
    Drawn {
        ms: ms.max(0.0),
        at: now,
        pass,
    }
}

/// The beat a deck is in at its drawn position, and that beat's place in its
/// bar (1–4). Counted from the track's beat grid, so beat and bar counters turn
/// over exactly as the waveform crosses each beat; the beat its last status
/// packet reported (they come only five times a second, so a counter driven by
/// them changed up to a fifth of a second late) is the fallback.
pub fn beat_at(
    track: Option<&TrackData>,
    position_ms: Option<i64>,
    status: &CdjStatus,
) -> Option<(i64, u8)> {
    let counted = track
        .and_then(|t| t.beat_grid.as_deref())
        .zip(position_ms)
        .and_then(|(grid, ms)| beat_in_grid(grid, ms));
    counted.or_else(|| {
        status
            .beat_number()
            .map(|b| (i64::from(b), status.beat_within_bar()))
    })
}

/// The beat at `ms` and its place in the bar, if `ms` is not before the first beat.
fn beat_in_grid(grid: &BeatGrid, ms: i64) -> Option<(i64, u8)> {
    let beat = grid.find_beat_at_time(ms.max(0) as u64);
    (beat >= 1).then(|| (beat, u8::try_from(grid.beat_within_bar(beat)).unwrap_or(0)))
}

/// Where a player at `ms` moving with `motion` will be after `lead`.
fn carried(ms: i64, motion: Motion, lead: Duration) -> i64 {
    if !motion.playing {
        return ms;
    }
    let moved = (motion.speed * lead.as_secs_f64() * 1000.0).round() as i64;
    if motion.reverse {
        (ms - moved).max(0)
    } else {
        ms + moved
    }
}

/// How much of a deck's track to show either side of the playhead, given the
/// strip's zoom (seconds of real time either side) and the deck's speed.
///
/// The strip is laid out in real time, as djay and rekordbox lay out theirs: a
/// pitched-up track is squeezed and a pitched-down one stretched. Decks playing
/// at the same tempo then show their beats the same distance apart, so when
/// they are in phase their beats line up across the whole strip, not just at
/// the playhead.
pub fn track_half_window(zoom_s: f32, speed: f64) -> f32 {
    let speed = if speed.is_finite() && speed > 0.05 {
        speed
    } else {
        1.0
    };
    (f64::from(zoom_s) * speed) as f32
}

#[cfg(test)]
mod tests {
    use super::{
        beat_in_grid, carried, settle, smoothed, Drawn, Motion, DEFAULT_INTERVAL, STALE_NS,
    };
    use beat_link::data::BeatGrid;
    use std::time::Duration;

    const PLAYING: Motion = Motion {
        playing: true,
        speed: 1.0,
        reverse: false,
    };
    /// One 120 Hz frame, in nanoseconds.
    const FRAME: u64 = 8_333_333;
    const T0: u64 = 1_000_000_000;

    fn drawn_at(ms: f64) -> Option<Drawn> {
        Some(Drawn {
            ms,
            at: T0,
            pass: 1,
        })
    }

    #[test]
    fn a_steadily_playing_deck_is_drawn_exactly_where_it_is() {
        // 8.33 ms on, the player is 8 ms further in (positions are whole ms).
        let next = settle(drawn_at(10_000.0), 10_008, PLAYING, T0 + FRAME, 2);
        assert!((next.ms - 10_008.0).abs() < 0.5, "drawn at {}", next.ms);
    }

    #[test]
    fn small_corrections_blend_in_instead_of_twitching() {
        // A packet puts the player 10 ms further on than the deck was heading.
        let next = settle(drawn_at(10_000.0), 10_018, PLAYING, T0 + FRAME, 2);
        let heading = 10_008.333;
        assert!(
            next.ms > heading && next.ms < heading + 3.0,
            "one frame takes only part of it: {}",
            next.ms
        );
        // Within a few blend times it has all been taken up.
        let mut drawn = next;
        let mut target: f64 = 10_018.0;
        for frame in 2..40u64 {
            target += 8.333;
            drawn = settle(
                Some(drawn),
                target.round() as i64,
                PLAYING,
                T0 + frame * FRAME,
                frame + 1,
            );
        }
        assert!(
            (drawn.ms - target).abs() < 1.0,
            "settled {} ms from the player",
            drawn.ms - target
        );
    }

    #[test]
    fn jumps_pauses_and_long_gaps_are_drawn_at_once() {
        let cue = settle(drawn_at(10_000.0), 64_000, PLAYING, T0 + FRAME, 2);
        assert_eq!(cue.ms, 64_000.0, "a hot cue or loop");
        let paused = Motion {
            playing: false,
            ..PLAYING
        };
        assert_eq!(
            settle(drawn_at(10_000.0), 10_030, paused, T0 + FRAME, 2).ms,
            10_030.0,
            "paused decks are exact"
        );
        assert_eq!(
            settle(drawn_at(10_000.0), 10_310, PLAYING, T0 + STALE_NS + 1, 2).ms,
            10_310.0,
            "not drawn for a while"
        );
        assert_eq!(
            settle(None, 10_000, PLAYING, T0, 1).ms,
            10_000.0,
            "first sight"
        );
    }

    #[test]
    fn reversing_decks_carry_on_backwards() {
        let reverse = Motion {
            reverse: true,
            ..PLAYING
        };
        let next = settle(drawn_at(10_000.0), 9_992, reverse, T0 + FRAME, 2);
        assert!((next.ms - 9_992.0).abs() < 0.5, "drawn at {}", next.ms);
    }

    #[test]
    fn beats_are_counted_at_the_drawn_position() {
        // 120 BPM from 100 ms, the bar starting on the first beat.
        let grid = BeatGrid::new(
            vec![1, 2, 3, 4, 1],
            vec![12_000; 5],
            vec![100, 600, 1_100, 1_600, 2_100],
        );
        assert_eq!(beat_in_grid(&grid, 50), None, "before the first beat");
        assert_eq!(beat_in_grid(&grid, 599), Some((1, 1)));
        assert_eq!(
            beat_in_grid(&grid, 600),
            Some((2, 2)),
            "turns over on the beat"
        );
        assert_eq!(beat_in_grid(&grid, 1_650), Some((4, 4)));
        assert_eq!(
            beat_in_grid(&grid, 2_150),
            Some((5, 1)),
            "and on into the next bar"
        );
    }

    const LEAD: Duration = Duration::from_millis(30);

    #[test]
    fn paused_players_are_drawn_where_they_are() {
        let paused = Motion {
            playing: false,
            speed: 1.0,
            reverse: false,
        };
        assert_eq!(carried(61_500, paused, LEAD), 61_500);
    }

    #[test]
    fn playing_players_are_drawn_where_they_will_be_at_their_pitch() {
        let normal = Motion {
            playing: true,
            speed: 1.0,
            reverse: false,
        };
        assert_eq!(carried(61_500, normal, LEAD), 61_530);
        let faster = Motion {
            playing: true,
            speed: 1.08,
            reverse: false,
        };
        assert_eq!(carried(61_500, faster, LEAD), 61_532);
    }

    #[test]
    fn reversing_players_are_drawn_earlier_but_never_before_the_start() {
        let reverse = Motion {
            playing: true,
            speed: 1.0,
            reverse: true,
        };
        assert_eq!(carried(61_500, reverse, LEAD), 61_470);
        assert_eq!(carried(10, reverse, LEAD), 0);
    }

    #[test]
    fn frame_interval_follows_the_frame_rate_without_jumping() {
        let mut interval = DEFAULT_INTERVAL;
        // One slow frame barely moves it.
        interval = smoothed(interval, 0.1);
        assert!(
            interval < 0.022,
            "one 100 ms frame moved the estimate to {interval}"
        );
        // A steady 120 Hz pulls it there.
        for _ in 0..200 {
            interval = smoothed(interval, 1.0 / 120.0);
        }
        assert!(
            (interval - 1.0 / 120.0).abs() < 0.0002,
            "settled at {interval}"
        );
        // Nonsense intervals are ignored or bounded.
        assert_eq!(smoothed(interval, f32::NAN), interval);
        assert!(smoothed(interval, 5.0) < 0.012);
    }

    #[test]
    fn track_half_window_scales_with_playback_speed() {
        assert_eq!(super::track_half_window(4.0, 0.0), 4.0);
        assert_eq!(super::track_half_window(4.0, f64::NAN), 4.0);
        assert_eq!(super::track_half_window(4.0, 1.0), 4.0);
        assert_eq!(super::track_half_window(4.0, 1.5), 6.0);
    }
}
