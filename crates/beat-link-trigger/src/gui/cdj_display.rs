//! The players' own screens, laid out the way each model draws its display, for
//! the CDJ Screens window: the CDJ-2000NXS2's 800 by 480 screen, measured from
//! its firmware running in an emulator, and the CDJ-3000's 1280 by 720 one, from
//! pictures of it. Everything is placed in the screen's own pixels and scaled to
//! fit, so the proportions stay the hardware's.
//!
//! Only what players report is drawn, plus My Settings last sent from here for
//! chrome they never report (quantize, tempo range, play mode, auto cue). Touch
//! buttons that are always on screen are drawn as they look, though they do
//! nothing here.
//!
//! Waveforms keep rekordbox's colors untouched (see [`waveform`]): markers sit in
//! the tick lanes above and below them, and loops are shaded behind them.

use super::cue_marks::{self, Band, CueLanes, DeckLoop, Marks};
use super::theme;
use super::waveform;
use crate::config::DisplayStyle;
use beat_link::data::{
    CueEntry, CueList, TrackMetadata, WaveformBars, WaveformPreview, WaveformStyle, WAVE_SILENCE,
};
use beat_link::packets::{CdjStatus, TrackSourceSlot};
use beat_link::player_settings::PlayerSettings;
use beat_link::TrackData;
use eframe::egui::{
    pos2, vec2, Align, Color32, CornerRadius, FontId, Galley, Mesh, Painter, Pos2, Rect, Shape,
    Stroke, StrokeKind, TextureHandle, Vec2,
};
use std::sync::Arc;

/// The screen layout drawn for a player.
pub(super) type Model = DisplayStyle;

/// Remaining time at which players start warning that the track is ending.
const END_WARNING_MS: i64 = 30_000;

/// The most minute marks drawn under an overview (a day), so a bogus length cannot
/// stall a frame drawing millions of them.
const MAX_MINUTE_MARKS: i64 = 24 * 60;

/// How many whole-minute marks a track `length_ms` long gets.
fn minute_marks(length_ms: i64) -> i64 {
    (length_ms / 60_000).clamp(0, MAX_MINUTE_MARKS)
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const WHITE: Color32 = Color32::WHITE;
const BLACK: Color32 = Color32::BLACK;
/// The red of beat ticks, the end warning and the CDJ-3000's playhead.
const RED: Color32 = rgb(0xff, 0x00, 0x00);
/// The inside of an outlined hot cue badge.
const BADGE_INSIDE: Color32 = rgb(0x08, 0x08, 0x08);
/// What players show for a value they don't have yet.
const HINT: Color32 = rgb(0x7c, 0x7d, 0x81);

/// Colors sampled from the CDJ-2000NXS2's screen.
mod nxs2 {
    use super::{rgb, Color32};
    pub const TITLE_BAR: Color32 = rgb(0x10, 0x30, 0x63);
    pub const BUTTON: Color32 = rgb(0x21, 0x24, 0x29);
    pub const BUTTON_EDGE: Color32 = rgb(0x39, 0x3c, 0x42);
    pub const BUTTON_TEXT: Color32 = rgb(0xde, 0xe7, 0xef);
    pub const ARROW: Color32 = rgb(0x08, 0x0c, 0x08);
    pub const ARROW_EDGE: Color32 = rgb(0x29, 0x2c, 0x31);
    /// The phase meter's boxes: the master's row in orange, this player's in blue.
    pub const BOX: Color32 = rgb(0x08, 0x0c, 0x08);
    pub const MASTER_EDGE: Color32 = rgb(0x9c, 0x45, 0x00);
    pub const MASTER_LIT: Color32 = rgb(0xff, 0x71, 0x00);
    pub const MASTER_DIM: Color32 = rgb(0x73, 0x34, 0x00);
    pub const PLAYER_EDGE: Color32 = rgb(0x08, 0x55, 0x9c);
    pub const PLAYER_LIT: Color32 = rgb(0x00, 0x3c, 0xff);
    pub const PLAYER_LIT_EDGE: Color32 = rgb(0x18, 0x9e, 0xff);
    pub const PLAYER_TEXT: Color32 = rgb(0x00, 0x96, 0xef);
    pub const PLAYER_DIM: Color32 = rgb(0x00, 0x55, 0x8c);
    /// The line between the waveform and the readouts.
    pub const RULE: Color32 = rgb(0x00, 0x0c, 0x14);
    pub const FRAME: Color32 = rgb(0xce, 0xcf, 0xce);
    pub const PLAYER_FRAME: Color32 = rgb(0x42, 0x41, 0x42);
    pub const PLAYER_LABEL: Color32 = rgb(0x8c, 0x8a, 0x8c);
    pub const ZOOM_EDGE: Color32 = rgb(0x84, 0x82, 0x84);
    pub const ZOOM_TEXT: Color32 = rgb(0xde, 0xdb, 0xde);
    pub const DIM_LABEL: Color32 = rgb(0x4a, 0x49, 0x4a);
    /// The strip under the overview: the part still to play is light.
    pub const STRIP: Color32 = rgb(0xe6, 0xe7, 0xe6);
    pub const STRIP_EDGE: Color32 = rgb(0x4a, 0x49, 0x4a);
    pub const NEEDLE: Color32 = rgb(0x08, 0x0c, 0x08);
    pub const NEEDLE_EDGE: Color32 = rgb(0x29, 0x2c, 0x31);
    pub const NEEDLE_TEXT: Color32 = rgb(0x9c, 0xa2, 0x9c);
}

/// Colors of the CDJ-3000's screen.
mod cdj3000 {
    use super::{rgb, Color32};
    pub const HEADER: Color32 = rgb(0x1e, 0x1e, 0x1e);
    pub const HEADER_EDGE: Color32 = rgb(0x30, 0x30, 0x30);
    pub const SOURCE: Color32 = rgb(0x2f, 0x4d, 0x75);
    pub const SOURCE_EMPTY: Color32 = rgb(0x2a, 0x2a, 0x2a);
    pub const BUTTON: Color32 = rgb(0x2e, 0x2e, 0x2e);
    pub const BUTTON_TEXT: Color32 = rgb(0xd8, 0xd8, 0xd8);
    pub const SUBTITLE: Color32 = rgb(0xc8, 0xc8, 0xc8);
    pub const LANE: Color32 = rgb(0x12, 0x12, 0x12);
    pub const BEAT: Color32 = rgb(0xb4, 0xb4, 0xb4);
    pub const PLAYHEAD: Color32 = rgb(0xe8, 0x14, 0x1e);
    pub const MASTER: Color32 = rgb(0xff, 0x8c, 0x00);
    pub const COUNTDOWN: Color32 = rgb(0xe6, 0x20, 0x20);
    pub const LABEL: Color32 = rgb(0xb4, 0xb4, 0xb4);
    pub const LABEL_OFF: Color32 = rgb(0x5a, 0x5a, 0x5a);
    pub const TIMELINE: Color32 = rgb(0x5a, 0x5a, 0x5a);
    pub const TIMELINE_TEXT: Color32 = rgb(0x9a, 0x9a, 0x9a);
}

/// Screen size helpers for the layouts in [`DisplayStyle`].
pub(super) trait ModelLayout {
    fn size(self) -> Vec2;
    fn fit(self, area: Rect) -> Rect;
}

impl ModelLayout for Model {
    fn size(self) -> Vec2 {
        match self {
            Model::Nxs2 => vec2(800.0, 480.0),
            Model::Cdj3000 => vec2(1280.0, 720.0),
        }
    }

    fn fit(self, area: Rect) -> Rect {
        let size = self.size();
        let scale = (area.width() / size.x).min(area.height() / size.y).max(0.0);
        Rect::from_center_size(area.center(), size * scale)
    }
}

/// Parts of the screen that come from My Settings. Players never report these,
/// so when nothing has been sent from here the players' shipping defaults are
/// used — otherwise the chrome that is always on a real screen would be blank.
#[derive(Debug, Clone)]
pub(super) struct KnownSettings {
    /// "CONTINUE" or "SINGLE".
    pub play_mode: &'static str,
    /// Whether quantize is on, and the digit the NXS2 puts in its box ("1").
    pub quantize_on: bool,
    pub quantize_digit: &'static str,
    /// The tempo range label ("±10", "±16", …).
    pub tempo_range: &'static str,
    /// Whether master tempo is on.
    pub master_tempo: bool,
    /// Whether Auto Cue is on (the A. CUE indicator).
    pub auto_cue: bool,
    /// Whether Hot Cue Auto Load is on (the A.HOT CUE badge).
    pub hot_cue_auto: bool,
}

impl Default for KnownSettings {
    fn default() -> Self {
        KnownSettings::from_settings(&PlayerSettings::default())
    }
}

impl KnownSettings {
    /// Values from the last preset sent to this player, or the players' defaults.
    pub fn from_sent(settings: Option<&PlayerSettings>) -> Self {
        match settings {
            Some(settings) => KnownSettings::from_settings(settings),
            None => KnownSettings::default(),
        }
    }

    fn from_settings(settings: &PlayerSettings) -> Self {
        let value = |key| settings.values.get(key).map(String::as_str);
        let play_mode = match value("auto-play-mode") {
            Some("Continue") => "CONTINUE",
            _ => "SINGLE",
        };
        let quantize_on = value("quantize") != Some("Off");
        let quantize_digit = quantize_digit(value("quantize-beat-value").unwrap_or("Beat"));
        let tempo_range = value("tempo-range")
            .and_then(|v| ["±6", "±10", "±16", "Wide"].into_iter().find(|t| *t == v))
            .unwrap_or("±6");
        let master_tempo = value("master-tempo") != Some("Off");
        let auto_cue = value("auto-cue") != Some("Off");
        let hot_cue_auto = matches!(value("auto-load-mode"), Some("On" | "rekordbox"));
        KnownSettings { play_mode, quantize_on, quantize_digit, tempo_range, master_tempo, auto_cue, hot_cue_auto }
    }
}

fn quantize_digit(beat: &str) -> &'static str {
    match beat {
        "Beat" => "1",
        "Half Beat" => "½",
        "Quarter Beat" => "¼",
        "Eighth Beat" => "⅛",
        _ => "1",
    }
}

/// What a screen shows, gathered by the window each frame.
pub(super) struct Readout<'a> {
    pub number: u8,
    pub status: &'a CdjStatus,
    pub track: Option<&'a TrackData>,
    pub position_ms: Option<i64>,
    pub length_ms: Option<i64>,
    pub style: WaveformStyle,
    /// Seconds of audio either side of the playhead.
    pub half_window_s: f32,
    /// Show the time remaining rather than elapsed.
    pub remaining: bool,
    pub art: Option<&'a TextureHandle>,
    pub counters: Counters,
    /// The tempo master's number and counters, which may be this player's own.
    pub master: Option<(u8, Counters)>,
    /// My Settings last sent to this player, when any.
    pub known: KnownSettings,
    /// The time in seconds, for what flashes.
    pub now: f64,
}

/// Where a player is in its bar, and how far it is from its next cue, at its
/// drawn position, so both turn over as its waveform crosses each beat.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Counters {
    /// The beat within the bar, 1 to 4.
    pub beat_within_bar: Option<u8>,
    /// Bars and beats to the next cue as players show it ("04.1"), when there
    /// is one ahead.
    pub countdown: Option<String>,
}

impl Counters {
    pub fn of(track: Option<&TrackData>, position_ms: Option<i64>, status: &CdjStatus) -> Self {
        if !status.is_track_loaded() {
            return Counters::default();
        }
        let counted = super::playhead::beat_at(track, position_ms, status);
        let beat_within_bar = counted.map(|(_, b)| b).filter(|b| (1..=4).contains(b));
        // The player counted down from the beat it last reported; carry its count
        // on by the beats drawn since.
        let since = counted
            .zip(status.beat_number())
            .map_or(0, |((drawn, _), reported)| drawn - i64::from(reported));
        Counters {
            beat_within_bar,
            countdown: countdown_text(status.cue_countdown(), since),
        }
    }
}

impl Readout<'_> {
    fn metadata(&self) -> Option<&TrackMetadata> {
        self.track.and_then(|t| t.metadata.as_ref())
    }

    fn key(&self) -> Option<&str> {
        self.metadata()
            .and_then(|m| m.key.as_ref())
            .map(|k| k.label.as_str())
            .filter(|k| !k.is_empty())
    }

    fn cues(&self) -> Option<&CueList> {
        self.track.and_then(|t| t.cue_list.as_ref())
    }

    fn marks(&self) -> Marks<'_> {
        Marks {
            cues: self.cues(),
            deck_loop: DeckLoop::from_status(self.status),
        }
    }

    fn fraction(&self) -> Option<f32> {
        match (self.position_ms, self.length_ms) {
            (Some(p), Some(l)) if l > 0 => Some((p as f64 / l as f64).clamp(0.0, 1.0) as f32),
            _ => None,
        }
    }

    /// Whether the end-of-track warning is lit this moment: steadily once the end
    /// is near, flashing while the track plays on toward it.
    fn warning_lit(&self) -> bool {
        let near = matches!((self.position_ms, self.length_ms), (Some(p), Some(l)) if l - p <= END_WARNING_MS);
        near && (!self.status.is_playing() || (self.now * 2.0).fract() < 0.5)
    }

    /// The time readout: its caption is remaining or elapsed, then minutes and
    /// seconds, then milliseconds.
    fn time(&self) -> (bool, String, String) {
        match (self.position_ms, self.length_ms) {
            (Some(pos), Some(len)) if self.remaining => {
                let (main, ms) = clock(len - pos);
                (true, main, ms)
            }
            (Some(pos), _) => {
                let (main, ms) = clock(pos);
                (false, main, ms)
            }
            (None, _) => (self.remaining, "--:--".into(), ".---".into()),
        }
    }

    fn time_color(&self) -> Color32 {
        if self.warning_lit() {
            RED
        } else {
            WHITE
        }
    }

    fn track_number(&self) -> String {
        match self.status.track_number() {
            n if n > 0 && self.status.is_track_loaded() => format!("{n:02}"),
            _ => "--".into(),
        }
    }

    fn bpm(&self) -> (String, String) {
        if self.status.has_bpm() {
            bpm_parts(self.status.effective_tempo())
        } else {
            ("--".into(), ".-".into())
        }
    }

    fn pitch(&self) -> (Option<char>, String) {
        pitch_parts(beat_link::util::pitch_to_percentage(self.status.pitch))
    }
}

/// Draw a player's screen into `screen`, a rectangle of its shape (see
/// [`Model::fit`]). Returns where its time readout is: clicking it switches
/// between remaining and elapsed time, as touching it does on the players.
pub(super) fn paint(painter: &Painter, screen: Rect, model: Model, readout: &Readout) -> Rect {
    let c = Canvas {
        painter,
        origin: screen.min,
        scale: screen.width() / model.size().x,
    };
    painter.rect_filled(screen, CornerRadius::ZERO, BLACK);
    match model {
        Model::Nxs2 => paint_nxs2(&c, readout),
        Model::Cdj3000 => paint_3000(&c, readout),
    }
}

// The CDJ-2000NXS2.

fn paint_nxs2(c: &Canvas, r: &Readout) -> Rect {
    nxs2_title(c, r);
    nxs2_touch_row(c, r);
    nxs2_detail(c, r);
    // Measured from the firmware capture: a 4-pixel rule under the waveform.
    c.fill(c.rect(0.0, 294.0, 800.0, 298.0), nxs2::RULE);

    // Player / track / time / tempo / BPM — positions from the 800×480 capture.
    let player = c.rect(18.0, 302.0, 85.0, 362.0);
    c.frame(player, 1.0, nxs2::PLAYER_FRAME);
    c.text(51.5, 318.0, Align::Center, "PLAYER", 12.0, nxs2::PLAYER_LABEL);
    c.text(51.5, 357.0, Align::Center, &r.number.to_string(), 46.0, WHITE);
    c.text(105.0, 315.0, Align::Min, "TRACK", 12.5, WHITE);
    c.text(101.0, 361.0, Align::Min, &r.track_number(), 43.0, WHITE);
    c.text(51.5, 378.0, Align::Center, r.known.play_mode, 11.0, WHITE);
    if r.known.hot_cue_auto {
        // A.HOT CUE badge, measured at ~190–289 × 318–338.
        let badge = c.rect(200.0, 318.0, 280.0, 338.0);
        c.frame(badge, 1.0, nxs2::ZOOM_EDGE);
        c.text(240.0, 333.0, Align::Center, "A.HOT CUE", 9.5, nxs2::ZOOM_TEXT);
    } else if r.known.auto_cue {
        c.text(240.0, 333.0, Align::Center, "A. CUE", 10.0, nxs2::ZOOM_TEXT);
    }
    let (remaining, main, ms) = r.time();
    c.text(290.0, 315.0, Align::Min, if remaining { "REMAIN" } else { "TIME" }, 12.5, WHITE);
    let time = c.digits(286.0, 361.0, Align::Min, &[(&main, 56.0), (&ms, 33.0)], r.time_color());
    c.text(521.0, 315.0, Align::Min, "TEMPO", 12.5, WHITE);
    let (sign, pitch) = r.pitch();
    let pitch = sign.map_or(pitch.clone(), |s| format!("{s}{pitch}"));
    c.text(643.0, 360.0, Align::Max, &pitch, 40.0, WHITE);
    c.text(647.0, 361.0, Align::Min, "%", 19.0, WHITE);
    if r.known.master_tempo {
        c.text(521.0, 378.0, Align::Min, "MT", 12.0, WHITE);
    }
    if r.status.is_synced() {
        c.text(560.0, 378.0, Align::Min, "SYNC", 12.0, nxs2::PLAYER_LIT_EDGE);
    }
    let master = r.status.is_tempo_master();
    c.frame(c.rect(679.0, 302.0, 782.0, 362.0), 1.0, if master { cdj3000::MASTER } else { nxs2::FRAME });
    let (whole, tenths) = r.bpm();
    c.digits(772.0, 342.0, Align::Max, &[(&whole, 42.0), (&tenths, 28.0)], WHITE);
    if master {
        c.text(686.0, 357.0, Align::Min, "MASTER", 10.5, cdj3000::MASTER);
    }
    c.text(772.0, 357.0, Align::Max, "BPM", 10.5, WHITE);
    // Tempo-range box under the BPM box (716–781 × 382–404).
    let range = c.rect(716.0, 382.0, 782.0, 404.0);
    c.frame(range, 1.5, RED);
    c.text(749.0, 399.0, Align::Center, r.known.tempo_range, 13.0, RED);

    nxs2_overview(c, r);
    // Drawn after the overview so the red warning sits on top of it, as on the player.
    if r.status.is_track_loaded() && r.counters.countdown.is_none() {
        c.text(400.0, 396.0, Align::Center, "NO HOT CUE POINT", 12.0, RED);
    }
    nxs2_quantize(c, r);
    // Needle pill (101–698 × 443–454).
    let needle = c.rect(100.0, 443.0, 700.0, 455.0);
    c.painter.rect_filled(needle, CornerRadius::same(c.radius(7.0)), nxs2::NEEDLE);
    c.painter.rect_stroke(needle, CornerRadius::same(c.radius(7.0)), Stroke::new(c.px(1.0), nxs2::NEEDLE_EDGE), StrokeKind::Inside);
    c.text(400.0, 452.0, Align::Center, "NEEDLE COUNTDOWN", 10.0, nxs2::NEEDLE_TEXT);
    time.union(c.rect(286.0, 302.0, 300.0, 362.0))
}

/// QUANTIZE caption and digit box at the bottom left (18–84 × 426–454).
fn nxs2_quantize(c: &Canvas, r: &Readout) {
    let color = if r.known.quantize_on { RED } else { nxs2::DIM_LABEL };
    c.text(51.0, 424.0, Align::Center, "QUANTIZE", 9.5, color);
    let box_ = c.rect(30.0, 428.0, 72.0, 454.0);
    c.frame(box_, 1.5, color);
    c.text(51.0, 449.0, Align::Center, r.known.quantize_digit, 20.0, color);
}

/// The blue title bar: a note, the title, and the key.
fn nxs2_title(c: &Canvas, r: &Readout) {
    c.fill(c.rect(18.0, 12.0, 782.0, 42.0), nxs2::TITLE_BAR);
    let Some(md) = r.metadata() else { return };
    let mut right = 770.0;
    if let Some(key) = r.key() {
        let width = c.measure(key, 22.0);
        c.text(772.0, 36.0, Align::Max, key, 22.0, WHITE);
        let icon = c.rect(772.0 - width - 25.0, 18.0, 772.0 - width - 6.0, 35.0);
        c.fill(icon, WHITE);
        c.text(
            772.0 - width - 15.5,
            32.0,
            Align::Center,
            "b#",
            11.0,
            nxs2::TITLE_BAR,
        );
        right = 772.0 - width - 35.0;
    }
    paint_note(c, 37.0, 36.0, 17.0, WHITE);
    c.fitted_text(60.0, 36.0, &md.title, 21.0, WHITE, right - 60.0);
}

/// The touch buttons along the top, and between them the phase meter: the beat
/// within the bar of the tempo master (orange) and of this player (blue), each
/// with its countdown to the next memory cue.
fn nxs2_touch_row(c: &Canvas, r: &Readout) {
    // LOOP MODE 19–84×54–104; BEAT JUMP 716–780×54–104 (mirrored).
    for (x0, x1, lines) in [(19.0, 84.0, ["LOOP", "MODE"]), (716.0, 780.0, ["BEAT", "JUMP"])] {
        let button = c.rect(x0, 54.0, x1, 104.0);
        c.fill(button, nxs2::BUTTON);
        c.frame(button, 1.0, nxs2::BUTTON_EDGE);
        c.text((x0 + x1) / 2.0, 74.0, Align::Center, lines[0], 12.5, nxs2::BUTTON_TEXT);
        c.text((x0 + x1) / 2.0, 91.0, Align::Center, lines[1], 12.5, nxs2::BUTTON_TEXT);
    }
    // Beat-jump arrows with "1 Beat", measured at 131–199 and 635–703.
    let left = [(131.0, 79.5), (157.0, 53.0), (199.0, 53.0), (199.0, 105.0), (157.0, 105.0)];
    let right = [(703.0, 79.5), (677.0, 105.0), (635.0, 105.0), (635.0, 53.0), (677.0, 53.0)];
    for (points, label_x) in [(left, 168.0), (right, 670.0)] {
        let points: Vec<Pos2> = points.iter().map(|&(x, y)| c.pos(x, y)).collect();
        c.painter.add(Shape::convex_polygon(points, nxs2::ARROW, Stroke::new(c.px(1.0), nxs2::ARROW_EDGE)));
        c.text(label_x, 85.0, Align::Center, "1 Beat", 11.0, WHITE);
    }

    let master = r
        .master
        .as_ref()
        .map(|(_, counters)| counters.clone())
        .unwrap_or_default();
    let rows = [
        (
            59.0,
            master,
            (
                nxs2::MASTER_EDGE,
                nxs2::MASTER_LIT,
                nxs2::MASTER_LIT,
                nxs2::MASTER_DIM,
            ),
        ),
        (
            83.0,
            r.counters.clone(),
            (
                nxs2::PLAYER_EDGE,
                nxs2::PLAYER_LIT,
                nxs2::PLAYER_TEXT,
                nxs2::PLAYER_DIM,
            ),
        ),
    ];
    for (
        top,
        Counters {
            beat_within_bar: beat,
            countdown,
        },
        (edge, lit, text, dim),
    ) in rows
    {
        for i in 0..4u8 {
            let x0 = 293.0 + 54.0 * f32::from(i);
            let cell = c.rect(x0, top, x0 + 49.0, top + 16.0);
            let on = beat == Some(i + 1);
            c.fill(cell, if on { lit } else { nxs2::BOX });
            c.frame(
                cell,
                1.0,
                if on && edge == nxs2::PLAYER_EDGE {
                    nxs2::PLAYER_LIT_EDGE
                } else {
                    edge
                },
            );
            if i < 3 {
                c.fill(c.rect(x0 + 49.0, top + 7.0, x0 + 54.0, top + 9.0), edge);
            }
        }
        let value = countdown.clone().unwrap_or_else(|| "--.-".into());
        c.text(556.0, top + 15.0, Align::Max, &value, if countdown.is_some() { 15.0 } else { 12.0 }, if countdown.is_some() { text } else { dim });
        c.text(561.0, top + 15.0, Align::Min, "Bars", 11.0, text);
    }
}

/// The scrolling waveform with its beat ticks, cues and playhead.
fn nxs2_detail(c: &Canvas, r: &Readout) {
    // The label sits under the waveform, outside the clip that keeps the
    // waveform in its lane.
    c.zoom_label(681.0, 272.0);
    let span = c.rect(18.0, 125.0, 782.0, 268.0);
    let wave = c.rect(18.0, 150.0, 782.0, 242.0);
    let painter = c.painter.with_clip_rect(span);
    let c = &Canvas {
        painter: &painter,
        ..*c
    };
    let (Some(track), Some(pos)) = (r.track, r.position_ms) else {
        c.text(
            400.0,
            201.0,
            Align::Center,
            if r.status.is_track_loaded() {
                "Waiting for the waveform…"
            } else {
                ""
            },
            14.0,
            HINT,
        );
        return;
    };
    let d = Detail::new(span, wave, pos as f64, r.half_window_s);
    cue_marks::paint_loop_bands(
        c.painter,
        &CueLanes::new(span, Band::Detail),
        &r.marks(),
        &|ms| d.x_at(ms as f64),
    );
    if !paint_detail_wave(c.painter, &d, track, r.style) {
        c.text(
            400.0,
            201.0,
            Align::Center,
            "Waiting for the waveform…",
            14.0,
            HINT,
        );
    }
    let ticks = Ticks {
        beat: [(133.0, 140.0), (252.0, 259.0)],
        downbeat: [(125.0, 137.0), (255.0, 267.0)],
        beat_width: 1.0,
        downbeat_width: 2.0,
        beat_color: WHITE,
        downbeat_color: RED,
    };
    paint_ticks(c, &d, track, &ticks);
    if let Some(cues) = r.cues() {
        let rows = CueRows {
            badges: &[125.0, 256.0],
            side: 11.0,
            look: BadgeLook::Outline,
            memory: &[(125.0, 133.0), (267.0, 259.0)],
            memory_width: 11.0,
        };
        paint_cues(
            c,
            cues,
            &|ms| d.x_at(ms as f64),
            span.x_range().into(),
            &rows,
        );
    }
    c.bar(span.center().x, 125.0, 268.0, 3.0, WHITE);
}

/// The whole track: its waveform standing on the strip that shows how much is
/// left to play, the cues above and below it, and minute marks.
fn nxs2_overview(c: &Canvas, r: &Readout) {
    // Overview wave is short (384–404); the remain strip sits at 422–427.
    let wave = c.rect(100.0, 384.0, 700.0, 404.0);
    let strip = c.rect(100.0, 422.0, 700.0, 428.0);
    let at = |f: f32| wave.left() + f * wave.width();
    c.frame(strip, 1.0, nxs2::STRIP_EDGE);
    let Some(track) = r.track else { return };
    let length = r.length_ms.filter(|l| *l > 0);
    let x_at = |ms: i64| at(length.map_or(0.0, |l| ms as f32 / l as f32));
    if length.is_some() {
        cue_marks::paint_loop_bands(c.painter, &CueLanes::new(c.rect(100.0, 371.0, 700.0, 430.0), Band::Overview), &r.marks(), &x_at);
    }
    if let Some(preview) = track.preview_in(r.style) {
        paint_overview_wave(c.painter, wave, preview);
    }
    let played = r.fraction().unwrap_or(0.0);
    let rest = Rect::from_min_max(pos2(at(played), strip.top()), strip.max).shrink(c.px(1.0) / 2.0);
    c.fill(rest, if r.warning_lit() { RED } else { nxs2::STRIP });
    if let Some(length) = length {
        for minute in 1..=minute_marks(length) {
            c.bar(x_at(minute * 60_000), 430.0, 436.0, 1.0, WHITE);
        }
        if let Some(cues) = r.cues() {
            let rows = CueRows { badges: &[371.0, 406.0], side: 11.0, look: BadgeLook::Outline, memory: &[(371.0, 379.0)], memory_width: 11.0 };
            paint_cues(c, cues, &x_at, wave.x_range().into(), &rows);
        }
    }
    if let Some(f) = r.fraction() {
        c.bar(at(f), 382.0, 428.0, 3.0, WHITE);
    }
}

// The CDJ-3000.

fn paint_3000(c: &Canvas, r: &Readout) -> Rect {
    header_3000(c, r);
    countdown_3000(c, r);
    detail_3000(c, r);

    let player = c.rect(74.0, 492.0, 160.0, 562.0);
    c.frame(player, 2.0, WHITE);
    c.text(117.0, 512.0, Align::Center, "PLAYER", 14.0, cdj3000::LABEL);
    c.text(117.0, 554.0, Align::Center, &r.number.to_string(), 44.0, WHITE);
    // Beat-jump size (CDJ-3000 default is 16) between the player box and TRACK.
    c.text(200.0, 512.0, Align::Center, "BEAT JUMP", 11.0, cdj3000::LABEL_OFF);
    c.text(200.0, 554.0, Align::Center, "16", 36.0, WHITE);
    c.text(280.0, 510.0, Align::Min, "TRACK", 14.0, cdj3000::LABEL);
    c.text(278.0, 560.0, Align::Min, &r.track_number(), 46.0, WHITE);
    if r.known.quantize_on {
        c.text(400.0, 512.0, Align::Min, "QUANTIZE", 11.0, cdj3000::LABEL);
        c.text(400.0, 548.0, Align::Min, r.known.quantize_digit, 28.0, WHITE);
    }
    if r.known.hot_cue_auto {
        c.text(460.0, 530.0, Align::Min, "A.HOT CUE", 12.0, WHITE);
    }
    if r.known.auto_cue {
        c.text(460.0, 552.0, Align::Min, "AUTO CUE", 12.0, cdj3000::LABEL);
    }

    let (remaining, main, ms) = r.time();
    let caption = c.text(516.0, 510.0, Align::Min, "REMAIN", 14.0, if remaining { WHITE } else { cdj3000::LABEL_OFF });
    let slash = c.text_after(caption, 510.0, " / ", 14.0, cdj3000::LABEL_OFF);
    c.text_after(slash, 510.0, "TIME", 14.0, if remaining { cdj3000::LABEL_OFF } else { WHITE });
    let time = c.digits(512.0, 562.0, Align::Min, &[(&main, 70.0), (&ms, 42.0)], r.time_color());
    c.text(516.0, 576.0, Align::Min, r.known.play_mode, 13.0, cdj3000::LABEL);

    c.text(812.0, 510.0, Align::Min, "TEMPO", 14.0, cdj3000::LABEL);
    c.text(950.0, 510.0, Align::Max, r.known.tempo_range, 13.0, cdj3000::LABEL);
    let (sign, pitch) = r.pitch();
    if let Some(sign) = sign {
        c.text(812.0, 556.0, Align::Min, &sign.to_string(), 40.0, WHITE);
    }
    c.text(950.0, 560.0, Align::Max, &pitch, 50.0, WHITE);
    c.text(955.0, 560.0, Align::Min, "%", 24.0, WHITE);

    let master = r.status.is_tempo_master();
    let accent = if master { cdj3000::MASTER } else { WHITE };
    c.frame(c.rect(1026.0, 492.0, 1188.0, 562.0), 2.0, accent);
    if master {
        let tag = c.rect(1104.0, 472.0, 1188.0, 492.0);
        c.fill(tag, cdj3000::MASTER);
        c.text(1146.0, 488.0, Align::Center, "MASTER", 13.0, BLACK);
    }
    c.text(1034.0, 510.0, Align::Min, "BPM", 13.0, accent);
    let (whole, tenths) = r.bpm();
    c.digits(1180.0, 554.0, Align::Max, &[(&whole, 52.0), (&tenths, 32.0)], accent);
    c.text(1188.0, 606.0, Align::Max, "KEY", 14.0, cdj3000::LABEL);
    c.text(1188.0, 650.0, Align::Max, r.key().unwrap_or("--"), 34.0, WHITE);
    if r.known.master_tempo {
        c.text(1100.0, 650.0, Align::Max, "MT", 18.0, WHITE);
    }

    overview_3000(c, r);
    time.union(c.rect(512.0, 492.0, 530.0, 566.0))
}

/// The bar along the top: where the track came from, its art, title, length,
/// BPM and key, and the touch buttons.
fn header_3000(c: &Canvas, r: &Readout) {
    c.fill(c.rect(0.0, 0.0, 1280.0, 76.0), cdj3000::HEADER);
    c.fill(c.rect(0.0, 76.0, 1280.0, 78.0), cdj3000::HEADER_EDGE);
    let source = c.rect(10.0, 8.0, 128.0, 68.0);
    let slot = slot_label(r.status.track_source_slot).filter(|_| r.status.is_track_loaded());
    c.painter.rect_filled(
        source,
        CornerRadius::same(c.radius(4.0)),
        if slot.is_some() {
            cdj3000::SOURCE
        } else {
            cdj3000::SOURCE_EMPTY
        },
    );
    if let Some(slot) = slot {
        // Source button: slot name with the player number, e.g. "USB" over "1".
        c.text(69.0, 32.0, Align::Center, slot, 18.0, WHITE);
        c.text(69.0, 56.0, Align::Center, &r.status.track_source_player.to_string(), 16.0, WHITE);
    }
    for (x0, lines) in [
        (748.0, ["BEAT", "LOOP"]),
        (856.0, ["KEY", "SHIFT"]),
        (964.0, ["BEAT", "JUMP"]),
    ] {
        c.painter.rect_filled(
            c.rect(x0, 10.0, x0 + 96.0, 66.0),
            CornerRadius::same(c.radius(4.0)),
            cdj3000::BUTTON,
        );
        c.text(
            x0 + 48.0,
            34.0,
            Align::Center,
            lines[0],
            15.0,
            cdj3000::BUTTON_TEXT,
        );
        c.text(
            x0 + 48.0,
            54.0,
            Align::Center,
            lines[1],
            15.0,
            cdj3000::BUTTON_TEXT,
        );
    }
    // Info / shortcut / link icons on the right of the header (VDJ / 3000X diagram).
    for i in 0..3 {
        let x = 1080.0 + i as f32 * 58.0;
        c.painter.circle_filled(c.pos(x + 22.0, 38.0), 18.0 * c.scale, cdj3000::BUTTON);
        match i {
            0 => {
                c.text(x + 22.0, 44.0, Align::Center, "i", 18.0, cdj3000::BUTTON_TEXT);
            }
            1 => {
                // Shortcut: four dots (utility / quantize).
                for (dx, dy) in [(-6.0, -6.0), (6.0, -6.0), (-6.0, 6.0), (6.0, 6.0)] {
                    c.painter.circle_filled(c.pos(x + 22.0 + dx, 38.0 + dy), 2.2 * c.scale, cdj3000::BUTTON_TEXT);
                }
            }
            _ => {
                // Link / wireless: concentric arcs.
                c.painter.circle_stroke(c.pos(x + 22.0, 42.0), 5.0 * c.scale, Stroke::new(c.px(1.5), cdj3000::BUTTON_TEXT));
                c.painter.circle_stroke(c.pos(x + 22.0, 42.0), 10.0 * c.scale, Stroke::new(c.px(1.5), cdj3000::BUTTON_TEXT));
            }
        }
    }
    let Some(md) = r.metadata() else { return };
    waveform::paint_art(c.painter, c.rect(138.0, 8.0, 198.0, 68.0), r.art);
    paint_note(c, 212.0, 36.0, 21.0, WHITE);
    c.fitted_text(234.0, 36.0, &md.title, 27.0, WHITE, 730.0 - 234.0);
    let mut x = 234.0;
    let length =
        (md.duration > 0).then(|| format!("{:02}:{:02}", md.duration / 60, md.duration % 60));
    let bpm = (md.tempo > 0).then(|| format!("{:.1}", f64::from(md.tempo) / 100.0));
    for part in [length, bpm, r.key().map(str::to_string)]
        .into_iter()
        .flatten()
    {
        x += c.measure(&part, 21.0) + 24.0;
        c.text(
            x - c.measure(&part, 21.0) - 24.0,
            64.0,
            Align::Min,
            &part,
            21.0,
            cdj3000::SUBTITLE,
        );
    }
}

/// The countdown to the next memory cue, in bars and beats: the tempo master's
/// over this player's, when another player is master.
fn countdown_3000(c: &Canvas, r: &Readout) {
    if let Some((number, counters)) = r.master.as_ref().filter(|(n, _)| *n != r.number) {
        let badge = c.rect(150.0, 94.0, 170.0, 116.0);
        c.frame(badge, 2.0, cdj3000::MASTER);
        c.text(
            160.0,
            112.0,
            Align::Center,
            &number.to_string(),
            15.0,
            cdj3000::MASTER,
        );
        let value = c.text(
            178.0,
            116.0,
            Align::Min,
            counters.countdown.as_deref().unwrap_or("--.-"),
            30.0,
            cdj3000::MASTER,
        );
        c.text_after(value, 116.0, " Bars", 15.0, cdj3000::MASTER);
    }
    if r.status.is_track_loaded() {
        let value = c.text(
            178.0,
            148.0,
            Align::Min,
            r.counters.countdown.as_deref().unwrap_or("--.-"),
            30.0,
            cdj3000::COUNTDOWN,
        );
        c.text_after(value, 148.0, " Bars", 15.0, cdj3000::COUNTDOWN);
    }
}

fn detail_3000(c: &Canvas, r: &Readout) {
    let span = c.rect(0.0, 160.0, 1280.0, 434.0);
    let wave = c.rect(0.0, 198.0, 1280.0, 396.0);
    c.fill(c.rect(0.0, 160.0, 1280.0, 196.0), cdj3000::LANE);
    c.fill(c.rect(0.0, 398.0, 1280.0, 434.0), cdj3000::LANE);
    let painter = c.painter.with_clip_rect(span);
    let c = &Canvas {
        painter: &painter,
        ..*c
    };
    let center = span.center().x;
    if let (Some(track), Some(pos)) = (r.track, r.position_ms) {
        let d = Detail::new(span, wave, pos as f64, r.half_window_s);
        cue_marks::paint_loop_bands(
            c.painter,
            &CueLanes::new(span, Band::Detail),
            &r.marks(),
            &|ms| d.x_at(ms as f64),
        );
        if !paint_detail_wave(c.painter, &d, track, r.style) {
            c.text(
                640.0,
                305.0,
                Align::Center,
                "Waiting for the waveform…",
                22.0,
                HINT,
            );
        }
        let ticks = Ticks {
            beat: [(180.0, 196.0), (398.0, 414.0)],
            downbeat: [(166.0, 196.0), (398.0, 428.0)],
            beat_width: 2.0,
            downbeat_width: 3.0,
            beat_color: cdj3000::BEAT,
            downbeat_color: RED,
        };
        paint_ticks(c, &d, track, &ticks);
        if let Some(cues) = r.cues() {
            let rows = CueRows {
                badges: &[160.0, 414.0],
                side: 20.0,
                look: BadgeLook::Filled,
                memory: &[(160.0, 174.0), (434.0, 420.0)],
                memory_width: 18.0,
            };
            paint_cues(
                c,
                cues,
                &|ms| d.x_at(ms as f64),
                span.x_range().into(),
                &rows,
            );
        }
    } else if r.status.is_track_loaded() {
        c.text(
            640.0,
            305.0,
            Align::Center,
            "Waiting for the waveform…",
            22.0,
            HINT,
        );
    }
    c.bar(center, 160.0, 434.0, 3.0, cdj3000::PLAYHEAD);
    // Red tip above the playhead, white tip under it, as on the 3000.
    c.triangle(center, 160.0, 174.0, 22.0, cdj3000::PLAYHEAD);
    c.triangle(center, 434.0, 421.0, 18.0, WHITE);
}

/// The whole track standing on a timeline marked in minutes, hot cues above it.
fn overview_3000(c: &Canvas, r: &Readout) {
    let wave = c.rect(172.0, 598.0, 1108.0, 650.0);
    let at = |f: f32| wave.left() + f * wave.width();
    c.fill(c.rect(172.0, 650.0, 1108.0, 652.0), cdj3000::TIMELINE);
    let Some(track) = r.track else { return };
    let length = r.length_ms.filter(|l| *l > 0);
    let x_at = |ms: i64| at(length.map_or(0.0, |l| ms as f32 / l as f32));
    if length.is_some() {
        cue_marks::paint_loop_bands(
            c.painter,
            &CueLanes::new(c.rect(172.0, 578.0, 1108.0, 652.0), Band::Overview),
            &r.marks(),
            &x_at,
        );
    }
    if let Some(preview) = track.preview_in(r.style) {
        paint_overview_wave(c.painter, wave, preview);
    }
    if let Some(length) = length {
        let per_minute = wave.width() * 60_000.0 / length as f32;
        // Label every minute that leaves room for its label.
        let every = (1..=MAX_MINUTE_MARKS)
            .find(|n| per_minute * *n as f32 >= 46.0 * c.scale)
            .unwrap_or(MAX_MINUTE_MARKS);
        for minute in 1..=minute_marks(length) {
            let x = x_at(minute * 60_000);
            c.bar(x, 652.0, 660.0, 1.5, cdj3000::TIMELINE_TEXT);
            if minute % every == 0 {
                c.text_at(
                    x,
                    676.0,
                    Align::Center,
                    &format!("{minute}:00"),
                    13.0,
                    cdj3000::TIMELINE_TEXT,
                );
            }
        }
        if let Some(cues) = r.cues() {
            let rows = CueRows {
                badges: &[578.0],
                side: 18.0,
                look: BadgeLook::Filled,
                memory: &[(580.0, 592.0)],
                memory_width: 16.0,
            };
            paint_cues(c, cues, &x_at, wave.x_range().into(), &rows);
        }
    }
    if let Some(f) = r.fraction() {
        let x = at(f);
        c.bar(x, 586.0, 656.0, 2.0, cdj3000::PLAYHEAD);
        c.triangle(x, 574.0, 588.0, 18.0, cdj3000::PLAYHEAD);
        c.triangle(x, 665.0, 654.0, 14.0, WHITE);
    }
}

// Drawing shared by both screens.

/// A screen's own pixel grid, scaled onto the window. Coordinates passed in are
/// the screen's pixels unless a name says they are points.
#[derive(Clone, Copy)]
struct Canvas<'p> {
    painter: &'p Painter,
    origin: Pos2,
    scale: f32,
}

impl Canvas<'_> {
    fn pos(&self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y) * self.scale
    }

    fn y(&self, y: f32) -> f32 {
        self.origin.y + y * self.scale
    }

    fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(self.pos(x0, y0), self.pos(x1, y1))
    }

    /// A line width in points: never thinner than one, so it doesn't vanish.
    fn px(&self, width: f32) -> f32 {
        (width * self.scale).max(1.0)
    }

    fn radius(&self, r: f32) -> u8 {
        (r * self.scale).round().clamp(0.0, 255.0) as u8
    }

    fn font(&self, size: f32) -> FontId {
        theme::cdj_font((size * self.scale).max(1.0))
    }

    fn fill(&self, rect: Rect, color: Color32) {
        self.painter.rect_filled(rect, CornerRadius::ZERO, color);
    }

    fn frame(&self, rect: Rect, width: f32, color: Color32) {
        self.painter.rect_stroke(
            rect,
            CornerRadius::ZERO,
            Stroke::new(self.px(width), color),
            StrokeKind::Inside,
        );
    }

    /// A vertical bar centered on `x` (in points), `width` screen pixels wide.
    fn bar(&self, x: f32, y0: f32, y1: f32, width: f32, color: Color32) {
        let half = self.px(width) / 2.0;
        self.fill(
            Rect::from_min_max(pos2(x - half, self.y(y0)), pos2(x + half, self.y(y1))),
            color,
        );
    }

    /// A triangle on `x` (in points), its base along `base` and its point at `tip`.
    fn triangle(&self, x: f32, base: f32, tip: f32, width: f32, color: Color32) {
        let half = width * self.scale / 2.0;
        let points = vec![
            pos2(x - half, self.y(base)),
            pos2(x + half, self.y(base)),
            pos2(x, self.y(tip)),
        ];
        self.painter
            .add(Shape::convex_polygon(points, color, Stroke::NONE));
    }

    /// How wide text is, in screen pixels.
    fn measure(&self, text: &str, size: f32) -> f32 {
        self.painter
            .layout_no_wrap(text.to_string(), self.font(size), WHITE)
            .size()
            .x
            / self.scale
    }

    /// Text with its baseline at `baseline`, placed by `align` against `x`.
    /// Returns where it went.
    fn text(
        &self,
        x: f32,
        baseline: f32,
        align: Align,
        text: &str,
        size: f32,
        color: Color32,
    ) -> Rect {
        self.text_at(self.pos(x, 0.0).x, baseline, align, text, size, color)
    }

    /// [`Self::text`] at `x` in points.
    fn text_at(
        &self,
        x: f32,
        baseline: f32,
        align: Align,
        text: &str,
        size: f32,
        color: Color32,
    ) -> Rect {
        let galley = self
            .painter
            .layout_no_wrap(text.to_string(), self.font(size), color);
        self.place(galley, x, baseline, align, color)
    }

    /// Text following `before` on the same baseline.
    fn text_after(
        &self,
        before: Rect,
        baseline: f32,
        text: &str,
        size: f32,
        color: Color32,
    ) -> Rect {
        self.text_at(before.right(), baseline, Align::Min, text, size, color)
    }

    /// Text cut short with an ellipsis to fit `max_width` screen pixels.
    fn fitted_text(
        &self,
        x: f32,
        baseline: f32,
        text: &str,
        size: f32,
        color: Color32,
        max_width: f32,
    ) {
        let galley = fit_text(
            self.painter,
            text,
            self.font(size),
            color,
            max_width * self.scale,
        );
        self.place(galley, self.pos(x, 0.0).x, baseline, Align::Min, color);
    }

    /// A number set the way players set times and tempos: parts in falling
    /// sizes on one baseline, like a large "05:26" and a smaller ".828".
    fn digits(
        &self,
        x: f32,
        baseline: f32,
        align: Align,
        parts: &[(&str, f32)],
        color: Color32,
    ) -> Rect {
        let galleys: Vec<Arc<Galley>> = parts
            .iter()
            .map(|(text, size)| {
                self.painter
                    .layout_no_wrap(text.to_string(), self.font(*size), color)
            })
            .collect();
        let width: f32 = galleys.iter().map(|g| g.size().x).sum();
        let mut left = match align {
            Align::Min => self.pos(x, 0.0).x,
            Align::Center => self.pos(x, 0.0).x - width / 2.0,
            Align::Max => self.pos(x, 0.0).x - width,
        };
        let mut all = Rect::NOTHING;
        for galley in galleys {
            let placed = self.place(galley, left, baseline, Align::Min, color);
            left = placed.right();
            all = all.union(placed);
        }
        all
    }

    fn place(
        &self,
        galley: Arc<Galley>,
        x: f32,
        baseline: f32,
        align: Align,
        color: Color32,
    ) -> Rect {
        let size = galley.size();
        let left = match align {
            Align::Min => x,
            Align::Center => x - size.x / 2.0,
            Align::Max => x - size.x,
        };
        let rect = Rect::from_min_size(pos2(left, self.y(baseline) - ascent(&galley)), size);
        self.painter.galley(rect.min, galley, color);
        rect
    }

    /// The NXS2's ZOOM and GRID switch, with ZOOM chosen.
    fn zoom_label(&self, x: f32, y: f32) {
        self.frame(self.rect(x, y, x + 48.0, y + 16.0), 1.0, nxs2::ZOOM_EDGE);
        self.text(
            x + 24.0,
            y + 12.5,
            Align::Center,
            "ZOOM",
            10.5,
            nxs2::ZOOM_TEXT,
        );
        self.text(
            x + 53.0,
            y + 12.5,
            Align::Min,
            "– GRID",
            10.5,
            nxs2::DIM_LABEL,
        );
    }
}

/// How far a galley's first line sits below its top.
fn ascent(galley: &Galley) -> f32 {
    galley
        .rows
        .first()
        .and_then(|row| row.glyphs.first())
        .map_or(galley.size().y * 0.8, |glyph| glyph.pos.y)
}

/// The ♪ players put before a title, drawn so it needs no font.
fn paint_note(c: &Canvas, x: f32, baseline: f32, height: f32, color: Color32) {
    let k = height / 18.0;
    c.painter.circle_filled(
        c.pos(x + 3.6 * k, baseline - 3.4 * k),
        3.8 * k * c.scale,
        color,
    );
    c.fill(
        c.rect(
            x + 6.0 * k,
            baseline - height,
            x + 7.4 * k,
            baseline - 3.4 * k,
        ),
        color,
    );
    let flag = vec![
        c.pos(x + 6.0 * k, baseline - height),
        c.pos(x + 12.5 * k, baseline - height + 5.5 * k),
        c.pos(x + 12.5 * k, baseline - height + 8.5 * k),
        c.pos(x + 6.0 * k, baseline - height + 4.0 * k),
    ];
    c.painter
        .add(Shape::convex_polygon(flag, color, Stroke::NONE));
}

/// The short name of the slot a track was loaded from, as the CDJ-3000's source
/// button shows it.
fn slot_label(slot: TrackSourceSlot) -> Option<&'static str> {
    match slot {
        TrackSourceSlot::UsbSlot => Some("USB"),
        TrackSourceSlot::Usb2Slot => Some("USB2"),
        TrackSourceSlot::SdSlot => Some("SD"),
        TrackSourceSlot::CdSlot => Some("CD"),
        TrackSourceSlot::Collection => Some("rekordbox"),
        TrackSourceSlot::BeatportLinkStreaming | TrackSourceSlot::BeatportLinkStreamingAz => {
            Some("LINK")
        }
        TrackSourceSlot::NoTrack | TrackSourceSlot::Unknown => None,
    }
}

/// Where the scrolling waveform is and what it shows: `span` is the whole band,
/// tick lanes included, and the playhead is at its middle.
struct Detail {
    span: Rect,
    wave: Rect,
    position_ms: f64,
    ms_per_point: f64,
}

impl Detail {
    fn new(span: Rect, wave: Rect, position_ms: f64, half_window_s: f32) -> Self {
        let ms_per_point =
            f64::from(half_window_s) * 1000.0 / f64::from((span.width() / 2.0).max(1.0));
        Detail {
            span,
            wave,
            position_ms,
            ms_per_point,
        }
    }

    fn x_at(&self, ms: f64) -> f32 {
        self.span.center().x + ((ms - self.position_ms) / self.ms_per_point) as f32
    }

    fn time_at(&self, x: f32) -> f64 {
        self.position_ms + f64::from(x - self.span.center().x) * self.ms_per_point
    }
}

/// Draw the detail waveform's columns, mirrored about its middle as players
/// draw them, in the closest style to `style` the track has. False when the
/// track has no detail waveform yet.
fn paint_detail_wave(
    painter: &Painter,
    d: &Detail,
    track: &TrackData,
    style: WaveformStyle,
) -> bool {
    let Some(detail) = track.detail_in(style) else {
        return false;
    };
    let frames = detail.frame_count() as f64;
    let mid = d.wave.center().y;
    let half = (d.wave.height() / 2.0 - 0.5).max(1.0);
    let mut mesh = Mesh::default();
    for x in d.span.left().floor() as i32..d.span.right().ceil() as i32 {
        let f0 = d.time_at(x as f32) * waveform::HALF_FRAMES_PER_MS;
        let f1 = d.time_at(x as f32 + 1.0) * waveform::HALF_FRAMES_PER_MS;
        if f0 < 0.0 {
            continue;
        }
        if f0 >= frames {
            break;
        }
        // Zoomed in, points between frames are interpolated; zoomed out, the
        // loudest frame under each point is drawn, so peaks survive.
        let bars = if f1 - f0 < 1.0 {
            detail.bars_at(f0)
        } else {
            detail.bars(f0 as usize..f1 as usize)
        };
        waveform::add_bars(&mut mesh, x as f32, mid, &bars, half);
    }
    painter.add(Shape::mesh(mesh));
    true
}

/// Where a screen puts its beat ticks: the spans of a beat's and a downbeat's
/// tick above and below the waveform, in the screen's pixels.
struct Ticks {
    beat: [(f32, f32); 2],
    downbeat: [(f32, f32); 2],
    beat_width: f32,
    downbeat_width: f32,
    beat_color: Color32,
    downbeat_color: Color32,
}

fn paint_ticks(c: &Canvas, d: &Detail, track: &TrackData, ticks: &Ticks) {
    let Some(grid) = &track.beat_grid else { return };
    let start = d.time_at(d.span.left()).max(0.0) as u64;
    let end = d.time_at(d.span.right());
    let count = grid.beat_count() as i64;
    let mut beat = grid.find_beat_at_time(start).max(1);
    while beat <= count {
        let t = grid.time_within_track(beat) as f64;
        if t > end {
            break;
        }
        let x = d.x_at(t);
        if x >= d.span.left() {
            let (spans, width, color) = if grid.beat_within_bar(beat) == 1 {
                (ticks.downbeat, ticks.downbeat_width, ticks.downbeat_color)
            } else {
                (ticks.beat, ticks.beat_width, ticks.beat_color)
            };
            for (y0, y1) in spans {
                c.bar(x, y0, y1, width, color);
            }
        }
        beat += 1;
    }
}

/// How a screen draws hot cue badges.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BadgeLook {
    /// The NXS2's: an outline and letter in the cue's color.
    Outline,
    /// The CDJ-3000's: filled with the cue's color, the letter in black.
    Filled,
}

/// Where cue markers go: the tops of the rows of hot cue badges, and the base
/// and point of the memory cue triangles, in the screen's pixels.
struct CueRows<'a> {
    badges: &'a [f32],
    side: f32,
    look: BadgeLook,
    memory: &'a [(f32, f32)],
    memory_width: f32,
}

/// Memory cues, then hot cues over them in slot order, within `span` (in points).
fn paint_cues(
    c: &Canvas,
    cues: &CueList,
    x_at: &dyn Fn(i64) -> f32,
    span: std::ops::RangeInclusive<f32>,
    rows: &CueRows,
) {
    for cue in cues.entries.iter().filter(|cue| cue.hot_cue_number == 0) {
        let x = x_at(cue.cue_time);
        if span.contains(&x) {
            for &(base, tip) in rows.memory {
                c.triangle(
                    x,
                    base,
                    tip,
                    rows.memory_width,
                    cue_marks::memory_cue_color(cue.color_id),
                );
            }
        }
    }
    let mut hot: Vec<&CueEntry> = cues
        .entries
        .iter()
        .filter(|cue| cue.hot_cue_number > 0)
        .collect();
    hot.sort_by_key(|cue| cue.hot_cue_number);
    for cue in hot {
        let x = x_at(cue.cue_time);
        if span.contains(&x) {
            for &top in rows.badges {
                paint_badge(c, x, top, rows.side, cue, rows.look);
            }
        }
    }
}

fn paint_badge(c: &Canvas, x: f32, top: f32, side: f32, cue: &CueEntry, look: BadgeLook) {
    let s = side * c.scale;
    let rect = Rect::from_min_size(pos2(x - s / 2.0, c.y(top)), Vec2::splat(s));
    let color = cue_marks::hot_cue_color(cue);
    let ink = match look {
        BadgeLook::Outline => {
            c.fill(rect, BADGE_INSIDE);
            c.frame(rect, 1.5, color);
            color
        }
        BadgeLook::Filled => {
            c.fill(rect, color);
            BLACK
        }
    };
    let letter = char::from(b'A' + cue.hot_cue_number.saturating_sub(1).min(25)).to_string();
    let size = side * 0.72;
    // Centered on the cap height, which is about 0.72 of the size in Helvetica.
    c.text_at(
        rect.center().x,
        top + side / 2.0 + size * 0.36,
        Align::Center,
        &letter,
        size,
        ink,
    );
}

/// The whole-track waveform as players draw it: standing on its base line rather
/// than mirrored, each point the loudest of the segments under it.
fn paint_overview_wave(painter: &Painter, wave: Rect, preview: &WaveformPreview) {
    let segments = preview.segment_count();
    let width = wave.width().max(1.0) as usize;
    let mut mesh = Mesh::default();
    for x in 0..width {
        let first = x * segments / width;
        if first >= segments {
            break;
        }
        let last = ((x + 1) * segments / width).max(first + 1);
        add_standing_bars(
            &mut mesh,
            wave.left() + x as f32,
            wave.bottom(),
            &preview.bars(first..last),
            wave.height(),
        );
    }
    painter.add(Shape::mesh(mesh));
}

/// A column's bars, outside in, standing on `base` and a full `height` tall at
/// full reach. Silence is a one-point line along the base.
fn add_standing_bars(mesh: &mut Mesh, x: f32, base: f32, bars: &WaveformBars, height: f32) {
    if bars.iter().all(|b| b.reach <= 0.0) {
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(x, base - 1.0), pos2(x + 1.0, base)),
            waveform::rgb(WAVE_SILENCE),
        );
        return;
    }
    for bar in bars.iter().filter(|b| b.reach > 0.0) {
        let h = (bar.reach * height).max(1.0);
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(x, base - h), pos2(x + 1.0, base)),
            waveform::rgb(bar.color),
        );
    }
}

/// Lay text out on one line, cutting it short with an ellipsis if it is wider
/// than `max_width` points.
pub(super) fn fit_text(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Arc<Galley> {
    let full = painter.layout_no_wrap(text.to_string(), font.clone(), color);
    if full.size().x <= max_width {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    let shortened = |len: usize| format!("{}…", chars[..len].iter().collect::<String>().trim_end());
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if painter
            .layout_no_wrap(shortened(mid), font.clone(), color)
            .size()
            .x
            <= max_width
        {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    painter.layout_no_wrap(shortened(lo), font, color)
}

/// A cue countdown as players show it, bars then beats ("04.1" is four bars and
/// a beat away), from the count a player last reported, `since` beats ago.
/// `None` when no cue lies ahead (players report 511) or the count is unknown.
fn countdown_text(reported: u32, since: i64) -> Option<String> {
    let count = match reported {
        0 => 0,
        1..=256 => (i64::from(reported) - since.clamp(0, 4)).max(0),
        _ => return None,
    };
    Some(if count == 0 {
        "00.0".to_string()
    } else {
        format!("{:02}.{}", (count - 1) / 4, (count - 1) % 4 + 1)
    })
}

/// A time as players show it: minutes and seconds, then milliseconds.
fn clock(ms: i64) -> (String, String) {
    let ms = ms.max(0);
    (
        format!("{:02}:{:02}", ms / 60_000, (ms / 1000) % 60),
        format!(".{:03}", ms % 1000),
    )
}

/// A tempo in BPM as players show it, to a tenth: the whole beats and the tenth.
fn bpm_parts(bpm: f64) -> (String, String) {
    let tenths = (bpm * 10.0).round().max(0.0) as i64;
    ((tenths / 10).to_string(), format!(".{}", tenths % 10))
}

/// A pitch as players show it, to a hundredth of a percent, with its sign apart
/// (and none at zero).
fn pitch_parts(percent: f64) -> (Option<char>, String) {
    let hundredths = (percent * 100.0).round() as i64;
    let sign = match hundredths {
        0 => None,
        h if h > 0 => Some('+'),
        _ => Some('-'),
    };
    (
        sign,
        format!("{}.{:02}", hundredths.abs() / 100, hundredths.abs() % 100),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minute_marks_are_capped_at_a_day() {
        assert_eq!(minute_marks(0), 0);
        assert_eq!(minute_marks(59_999), 0);
        assert_eq!(minute_marks(6 * 60_000 + 30_000), 6);
        assert_eq!(minute_marks(i64::MAX), 24 * 60);
        assert_eq!(minute_marks(-60_000), 0);
    }

    #[test]
    fn models_get_their_own_screens() {
        assert_eq!(DisplayStyle::for_player("CDJ-3000", false), Model::Cdj3000);
        assert_eq!(DisplayStyle::for_player("CDJ-3000X", false), Model::Cdj3000);
        assert_eq!(DisplayStyle::for_player("CDJ-2000NXS2", false), Model::Nxs2);
        assert_eq!(DisplayStyle::for_player("XDJ-1000MK2", false), Model::Nxs2);
        assert_eq!(
            DisplayStyle::for_player("Simulated CDJ", true),
            Model::Cdj3000
        );
    }

    #[test]
    fn screens_keep_their_shape() {
        let wide = Model::Nxs2.fit(Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 480.0)));
        assert_eq!(wide.size(), vec2(800.0, 480.0));
        assert_eq!(wide.center(), pos2(500.0, 240.0));
        let tall = Model::Cdj3000.fit(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 1000.0)));
        assert_eq!(tall.size(), vec2(640.0, 360.0));
    }

    #[test]
    fn known_settings_read_what_was_sent() {
        let mut settings = PlayerSettings::default();
        assert!(settings.set("auto-play-mode", "Continue"));
        assert!(settings.set("quantize", "On"));
        assert!(settings.set("quantize-beat-value", "Beat"));
        assert!(settings.set("tempo-range", "±10"));
        assert!(settings.set("master-tempo", "On"));
        assert!(settings.set("auto-cue", "On"));
        assert!(settings.set("auto-load-mode", "On"));
        let known = KnownSettings::from_sent(Some(&settings));
        assert_eq!(known.play_mode, "CONTINUE");
        assert!(known.quantize_on);
        assert_eq!(known.quantize_digit, "1");
        assert_eq!(known.tempo_range, "±10");
        assert!(known.master_tempo);
        assert!(known.auto_cue);
        assert!(known.hot_cue_auto);
        // With nothing sent, the players' shipping defaults still fill the chrome.
        let defaults = KnownSettings::from_sent(None);
        assert_eq!(defaults.play_mode, "SINGLE");
        assert!(defaults.quantize_on);
        assert_eq!(defaults.tempo_range, "±6");
    }

    #[test]
    fn clock_shows_minutes_seconds_and_milliseconds() {
        assert_eq!(clock(0), ("00:00".to_string(), ".000".to_string()));
        assert_eq!(clock(326_828), ("05:26".to_string(), ".828".to_string()));
        assert_eq!(clock(-50), ("00:00".to_string(), ".000".to_string()));
    }

    #[test]
    fn bpm_shows_tenths() {
        assert_eq!(bpm_parts(141.0), ("141".to_string(), ".0".to_string()));
        assert_eq!(bpm_parts(124.26), ("124".to_string(), ".3".to_string()));
        assert_eq!(bpm_parts(127.96), ("128".to_string(), ".0".to_string()));
    }

    #[test]
    fn pitch_sign_stands_apart() {
        assert_eq!(pitch_parts(0.0), (None, "0.00".to_string()));
        assert_eq!(pitch_parts(0.001), (None, "0.00".to_string()));
        assert_eq!(pitch_parts(0.25), (Some('+'), "0.25".to_string()));
        assert_eq!(pitch_parts(-12.5), (Some('-'), "12.50".to_string()));
    }

    #[test]
    fn countdown_reads_like_the_players() {
        assert_eq!(countdown_text(511, 0), None);
        assert_eq!(countdown_text(300, 0), None);
        assert_eq!(countdown_text(0, 0).as_deref(), Some("00.0"));
        assert_eq!(countdown_text(1, 0).as_deref(), Some("00.1"));
        assert_eq!(countdown_text(17, 0).as_deref(), Some("04.1"));
        assert_eq!(countdown_text(16, 0).as_deref(), Some("03.4"));
    }

    #[test]
    fn countdown_carries_on_from_the_last_report() {
        assert_eq!(countdown_text(17, 1).as_deref(), Some("03.4"));
        assert_eq!(countdown_text(2, 3).as_deref(), Some("00.0"));
        // A report from ahead of the drawn beat, or one far behind, is not trusted.
        assert_eq!(countdown_text(17, -2).as_deref(), Some("04.1"));
        assert_eq!(countdown_text(40, 100).as_deref(), Some("08.4"));
    }

    #[test]
    fn slots_have_short_names() {
        assert_eq!(slot_label(TrackSourceSlot::UsbSlot), Some("USB"));
        assert_eq!(slot_label(TrackSourceSlot::SdSlot), Some("SD"));
        assert_eq!(slot_label(TrackSourceSlot::NoTrack), None);
    }
}
