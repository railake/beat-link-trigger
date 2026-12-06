//! Hot cues, memory cues and loops on waveforms, drawn the way rbxport draws them
//! on its decks (`src/views/player/Player.tsx` `CueMarkers`, with the colors of
//! `src/lib/hotCueColours.ts` and `src/lib/memoryCueColours.ts`), which follow
//! rekordbox 7's own:
//!
//! * a hot cue is a square badge in its color with a black letter: hung from the
//!   top with its left edge on the cue in the overview, centered on the cue in
//!   the detail. No line is drawn through the waveform for it;
//! * a memory cue (or memory loop) is a triangle pointing down at its position,
//!   in its own color and red without one, under the badge of any hot cue at the
//!   same place;
//! * a stored loop, memory or hot, is a band from its in point to its out point,
//!   and the loop the deck is playing a brighter band over it.
//!
//! rbxport hangs its badges over the top of the waveform and lays its loop bands
//! over it. Here waveforms keep rekordbox's colors untouched, so the markers sit
//! in a lane above the waveform, loop bands are painted behind it (they show in
//! the lanes and between its peaks), and each loop also gets a solid bar in a
//! strip under the waveform, where it reads at a glance.

use super::theme::{self, pal};
use beat_link::data::{rekordbox_color, CueEntry, CueList};
use beat_link::CdjStatus;
use eframe::egui::{pos2, vec2, Align2, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke};

/// How strongly a stored loop's band shows, and the band of the loop the deck
/// is playing (rbxport `.loopBand`, and `.loopBand[data-active]`).
const STORED_LOOP_BAND: f32 = 0.18;
const DECK_LOOP_BAND: f32 = 0.38;
/// How strongly a stored loop's bar shows in the strip under the waveform; the
/// deck's own loop is at full strength.
const STORED_LOOP_BAR: f32 = 0.6;

/// rekordbox's HOT CUE color table for CDJ (View › Color › HOT CUE color): the
/// `ColorTableIndex` an uncolored hot cue in slots A to P is drawn with, green
/// for the first bank and lime for the second, as the players draw them.
const CDJ_HOT_CUE_DEFAULTS: [u8; 16] = [
    22, 22, 22, 22, 22, 22, 22, 22, 26, 26, 26, 26, 26, 26, 26, 26,
];
/// Entry 16 of every HOT CUE color table: an uncolored hot loop is orange.
const HOT_LOOP_DEFAULT: u8 = 36;

/// The memory cue marker colors for rekordbox color ids 1 to 8 (pink, red,
/// orange, yellow, green, aqua, blue, purple), as rbxport measured rekordbox
/// drawing them on a deck's waveforms. Red is the waveform's red, which an
/// uncolored memory cue is drawn in too.
const MEMORY_CUE_COLORS: [Color32; 8] = [
    Color32::from_rgb(0xe7, 0x78, 0xf1),
    pal::MEMORY_CUE,
    Color32::from_rgb(0xeb, 0xa4, 0x4a),
    Color32::from_rgb(0xf4, 0xe4, 0x58),
    Color32::from_rgb(0x66, 0xdd, 0x42),
    Color32::from_rgb(0x56, 0xbd, 0xf3),
    Color32::from_rgb(0x20, 0x4f, 0xef),
    Color32::from_rgb(0x8b, 0x1e, 0xef),
];

/// The color of a hot cue's badge: its own, or the CDJ table's default for its
/// slot when it has none (orange for a hot loop).
pub fn hot_cue_color(cue: &CueEntry) -> Color32 {
    let default = if cue.is_loop {
        HOT_LOOP_DEFAULT
    } else {
        let slot = usize::from(cue.hot_cue_number.saturating_sub(1));
        CDJ_HOT_CUE_DEFAULTS
            .get(slot)
            .copied()
            .unwrap_or(HOT_LOOP_DEFAULT)
    };
    let (r, g, b) = cue
        .rekordbox_color
        .or(cue.embedded_color)
        .or_else(|| rekordbox_color(default))
        .unwrap_or((0xff, 0x8c, 0x00));
    Color32::from_rgb(r, g, b)
}

/// The color of a memory cue's triangle from its rekordbox color id, red for
/// none (0) or an id outside the table.
pub fn memory_cue_color(color_id: u8) -> Color32 {
    usize::from(color_id)
        .checked_sub(1)
        .and_then(|i| MEMORY_CUE_COLORS.get(i))
        .copied()
        .unwrap_or(pal::MEMORY_CUE)
}

/// The letter of hot cue `number` (1 is A).
fn hot_cue_letter(number: u8) -> char {
    char::from(b'A' + number.saturating_sub(1).min(25))
}

/// The loop a deck is playing, from its status (CDJ-3000s and later report it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeckLoop {
    pub in_ms: i64,
    pub out_ms: i64,
}

impl DeckLoop {
    /// The deck's loop, or `None` when it is not looping or cannot say.
    pub fn from_status(status: &CdjStatus) -> Option<Self> {
        let (start, end) = (status.loop_start(), status.loop_end());
        (end > start).then(|| DeckLoop {
            in_ms: i64::try_from(start).unwrap_or(i64::MAX),
            out_ms: i64::try_from(end).unwrap_or(i64::MAX),
        })
    }
}

/// What to mark on a waveform: the track's cues and the loop its deck is in.
#[derive(Clone, Copy, Debug, Default)]
pub struct Marks<'a> {
    pub cues: Option<&'a CueList>,
    pub deck_loop: Option<DeckLoop>,
}

/// A loop to draw, and whether it is the one the deck is playing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LoopSpan {
    in_ms: i64,
    out_ms: i64,
    active: bool,
}

/// The stored loops, memory and hot, then the deck's own over them.
fn loop_spans(marks: &Marks) -> Vec<LoopSpan> {
    let stored = marks
        .cues
        .into_iter()
        .flat_map(|c| &c.entries)
        .filter(|c| c.is_loop && c.loop_time > c.cue_time);
    let stored = stored.map(|c| LoopSpan {
        in_ms: c.cue_time,
        out_ms: c.loop_time,
        active: false,
    });
    let deck = marks.deck_loop.map(|l| LoopSpan {
        in_ms: l.in_ms,
        out_ms: l.out_ms,
        active: true,
    });
    stored.chain(deck).collect()
}

/// Which waveform the markers are on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    /// The whole-track overview: a badge hangs with its left edge on its cue.
    Overview,
    /// The scrolling detail: a badge is centered on its cue.
    Detail,
}

/// How a waveform's strip is shared: a lane of cue markers along the top, the
/// waveform, and a strip of loop bars under it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CueLanes {
    pub band: Band,
    /// The hot cue badge's side.
    pub badge: f32,
    /// The whole strip.
    pub rect: Rect,
    /// The lane of cue markers along the top.
    pub marks: Rect,
    /// Where the waveform goes.
    pub wave: Rect,
    /// The strip of loop bars under the waveform.
    pub foot: Rect,
}

impl CueLanes {
    /// Share `rect` for `band`, the lanes scaled to its height and never
    /// taking more than half of it from the waveform.
    pub fn new(rect: Rect, band: Band) -> Self {
        let h = rect.height().max(0.0);
        let (badge, marks_h, foot_h) = match band {
            // rbxport's detail: the memory cue's triangle at the top of the
            // lane, and the badge under it, over the triangle's point, its
            // last row the lane's last (rbxport #393).
            Band::Detail => {
                let b = (h * 0.15).clamp(7.0, 12.0).round();
                (b, (b * 1.6).round(), (b * 0.3).round().max(2.0))
            }
            // The overview hangs badges and memory cue heads from its top.
            Band::Overview => {
                let b = (h * 0.27).clamp(7.0, 12.0).round();
                (b, b, 2.0)
            }
        };
        let fit = if marks_h + foot_h > 0.0 {
            (h * 0.5 / (marks_h + foot_h)).min(1.0)
        } else {
            1.0
        };
        let (badge, marks_h, foot_h) = (badge * fit, marks_h * fit, foot_h * fit);
        let marks = Rect::from_min_max(rect.min, pos2(rect.right(), rect.top() + marks_h));
        let foot = Rect::from_min_max(pos2(rect.left(), rect.bottom() - foot_h), rect.max);
        let wave = Rect::from_min_max(
            pos2(rect.left(), marks.bottom()),
            pos2(rect.right(), foot.top()),
        );
        CueLanes {
            band,
            badge,
            rect,
            marks,
            wave,
            foot,
        }
    }

    /// The badge of a hot cue at `x`, or `None` when it is out of view. The
    /// overview pulls a badge at its far end back inside, since the letter is
    /// the point of it.
    pub fn badge_rect(&self, x: f32) -> Option<Rect> {
        let b = self.badge;
        let left = match self.band {
            Band::Overview => x.min(self.rect.right() - b).max(self.rect.left()),
            Band::Detail => x - b / 2.0,
        };
        let r = Rect::from_min_size(pos2(left, self.marks.bottom() - b), vec2(b, b));
        (r.right() > self.rect.left() && r.left() < self.rect.right()).then_some(r)
    }

    /// The triangle of a memory cue at `x`, pointing down at it from the top
    /// of the lane, or `None` when it is out of view.
    pub fn memory_triangle(&self, x: f32) -> Option<[Pos2; 3]> {
        let b = self.badge;
        // rbxport: a 13 by 10 head beside an 11 point badge on the overview,
        // a 16 by 11 triangle over it on the detail.
        let (w, h) = match self.band {
            Band::Overview => (b * 1.18, b * 0.9),
            Band::Detail => (b * 1.45, b),
        };
        let x = match self.band {
            Band::Overview => x
                .min(self.rect.right() - w / 2.0)
                .max(self.rect.left() + w / 2.0),
            Band::Detail => x,
        };
        if x + w / 2.0 <= self.rect.left() || x - w / 2.0 >= self.rect.right() {
            return None;
        }
        let top = self.marks.top();
        Some([
            pos2(x - w / 2.0, top),
            pos2(x + w / 2.0, top),
            pos2(x, top + h),
        ])
    }

    /// The span from `a` to `b` within the strip, at least a point wide so a
    /// short loop on a long track still shows, or `None` when out of view.
    fn span(&self, a: f32, b: f32) -> Option<(f32, f32)> {
        if b < self.rect.left() || a > self.rect.right() {
            return None;
        }
        let lo = a.max(self.rect.left());
        let hi = b
            .min(self.rect.right())
            .max((lo + 1.0).min(self.rect.right()));
        (hi > lo).then_some((lo, hi))
    }
}

/// Paint loop bands across the whole strip. Call this before the waveform: the
/// bands are behind it, showing in the lanes and between its peaks without
/// changing its colors. `x_at` places a time in milliseconds.
pub fn paint_loop_bands(
    painter: &Painter,
    lanes: &CueLanes,
    marks: &Marks,
    x_at: &dyn Fn(i64) -> f32,
) {
    for lp in loop_spans(marks) {
        if let Some((x1, x2)) = lanes.span(x_at(lp.in_ms), x_at(lp.out_ms)) {
            let strength = if lp.active {
                DECK_LOOP_BAND
            } else {
                STORED_LOOP_BAND
            };
            painter.rect_filled(
                Rect::from_x_y_ranges(x1..=x2, lanes.rect.y_range()),
                CornerRadius::ZERO,
                pal::LOOP.gamma_multiply(strength),
            );
        }
    }
}

/// Paint the loop bars under the waveform and the cue markers in the lane
/// above it. Call this after the waveform; nothing here touches it.
pub fn paint_cue_marks(
    painter: &Painter,
    lanes: &CueLanes,
    marks: &Marks,
    x_at: &dyn Fn(i64) -> f32,
) {
    for lp in loop_spans(marks) {
        if let Some((x1, x2)) = lanes.span(x_at(lp.in_ms), x_at(lp.out_ms)) {
            let color = if lp.active {
                pal::LOOP
            } else {
                pal::LOOP.gamma_multiply(STORED_LOOP_BAR)
            };
            painter.rect_filled(
                Rect::from_x_y_ranges(x1..=x2, lanes.foot.y_range()),
                CornerRadius::ZERO,
                color,
            );
        }
    }
    let Some(cues) = marks.cues else {
        return;
    };
    // Memory cues first, so a hot cue's badge sits over the triangle of a
    // memory cue it shares a place with, as rekordbox draws them. Hot cues
    // in slot order, so where two share a position the later slot is on top.
    for cue in cues.entries.iter().filter(|c| c.hot_cue_number == 0) {
        if let Some(points) = lanes.memory_triangle(x_at(cue.cue_time)) {
            painter.add(Shape::convex_polygon(
                points.to_vec(),
                memory_cue_color(cue.color_id),
                Stroke::NONE,
            ));
        }
    }
    let mut hot: Vec<&CueEntry> = cues
        .entries
        .iter()
        .filter(|c| c.hot_cue_number > 0)
        .collect();
    hot.sort_by_key(|c| c.hot_cue_number);
    for cue in hot {
        if let Some(badge) = lanes.badge_rect(x_at(cue.cue_time)) {
            painter.rect_filled(badge, CornerRadius::ZERO, hot_cue_color(cue));
            paint_letter(painter, badge, hot_cue_letter(cue.hot_cue_number));
        }
    }
}

/// The font a badge's letter is set in.
fn letter_font(badge: Rect) -> eframe::egui::FontId {
    theme::display_font(badge.height() * 0.82)
}

/// A badge's letter, black and bold. No bold face is loaded, so the letter is
/// struck twice a fraction of a point apart.
fn paint_letter(painter: &Painter, badge: Rect, letter: char) {
    let font = letter_font(badge);
    for dx in [-0.2, 0.2] {
        painter.text(
            badge.center() + vec2(dx, 0.0),
            Align2::CENTER_CENTER,
            letter,
            font.clone(),
            pal::CUE_LETTER,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use beat_link::packets::CdjStatusBuilder;
    use eframe::egui::{self, epaint::Shape as EShape, LayerId};
    use std::net::Ipv4Addr;

    fn cue(hot: u8, at: i64, loop_out: Option<i64>) -> CueEntry {
        CueEntry {
            hot_cue_number: hot,
            is_loop: loop_out.is_some(),
            cue_position: at * 150 / 1000,
            cue_time: at,
            loop_position: loop_out.unwrap_or(0) * 150 / 1000,
            loop_time: loop_out.unwrap_or(0),
            comment: String::new(),
            color_id: 0,
            embedded_color: None,
            rekordbox_color: None,
        }
    }

    #[test]
    fn hot_cues_keep_their_own_color() {
        let rekordbox = CueEntry {
            rekordbox_color: Some((0x30, 0x5a, 0xff)),
            embedded_color: Some((1, 2, 3)),
            ..cue(1, 0, None)
        };
        assert_eq!(
            hot_cue_color(&rekordbox),
            Color32::from_rgb(0x30, 0x5a, 0xff)
        );
        let embedded = CueEntry {
            embedded_color: Some((1, 2, 3)),
            ..cue(2, 0, None)
        };
        assert_eq!(hot_cue_color(&embedded), Color32::from_rgb(1, 2, 3));
    }

    #[test]
    fn uncolored_hot_cues_take_the_cdj_defaults() {
        assert_eq!(
            hot_cue_color(&cue(1, 0, None)),
            Color32::from_rgb(0x28, 0xe2, 0x14),
            "A is green"
        );
        assert_eq!(
            hot_cue_color(&cue(8, 0, None)),
            Color32::from_rgb(0x28, 0xe2, 0x14),
            "H is green"
        );
        assert_eq!(
            hot_cue_color(&cue(9, 0, None)),
            Color32::from_rgb(0xa5, 0xe1, 0x16),
            "I is lime"
        );
        assert_eq!(
            hot_cue_color(&cue(2, 0, Some(4_000))),
            Color32::from_rgb(0xff, 0x8c, 0x00),
            "a hot loop is orange"
        );
    }

    #[test]
    fn memory_cues_are_red_unless_colored() {
        assert_eq!(memory_cue_color(0), pal::MEMORY_CUE);
        assert_eq!(
            memory_cue_color(2),
            pal::MEMORY_CUE,
            "red is the waveform's red"
        );
        assert_eq!(memory_cue_color(1), Color32::from_rgb(0xe7, 0x78, 0xf1));
        assert_eq!(memory_cue_color(8), Color32::from_rgb(0x8b, 0x1e, 0xef));
        assert_eq!(memory_cue_color(9), pal::MEMORY_CUE);
    }

    #[test]
    fn hot_cue_letters_start_at_a() {
        assert_eq!(hot_cue_letter(1), 'A');
        assert_eq!(hot_cue_letter(16), 'P');
    }

    #[test]
    fn loops_are_the_stored_ones_then_the_decks() {
        let list = CueList {
            entries: vec![
                cue(0, 1_000, None),
                cue(0, 2_000, Some(4_000)),
                cue(3, 5_000, Some(6_000)),
                cue(0, 7_000, Some(7_000)),
            ],
        };
        let marks = Marks {
            cues: Some(&list),
            deck_loop: Some(DeckLoop {
                in_ms: 2_000,
                out_ms: 4_000,
            }),
        };
        assert_eq!(
            loop_spans(&marks),
            vec![
                LoopSpan {
                    in_ms: 2_000,
                    out_ms: 4_000,
                    active: false
                },
                LoopSpan {
                    in_ms: 5_000,
                    out_ms: 6_000,
                    active: false
                },
                LoopSpan {
                    in_ms: 2_000,
                    out_ms: 4_000,
                    active: true
                },
            ]
        );
        assert!(loop_spans(&Marks::default()).is_empty());
    }

    #[test]
    fn deck_loops_come_from_status() {
        let mut bytes = CdjStatusBuilder::default().build_bytes();
        let parse = |b: &[u8]| CdjStatus::parse(b, Ipv4Addr::LOCALHOST).unwrap();
        assert_eq!(DeckLoop::from_status(&parse(&bytes)), None, "not looping");
        bytes[0x1b6..0x1ba].copy_from_slice(&1_000u32.to_be_bytes());
        bytes[0x1be..0x1c2].copy_from_slice(&1_500u32.to_be_bytes());
        assert_eq!(
            DeckLoop::from_status(&parse(&bytes)),
            Some(DeckLoop {
                in_ms: 65_536,
                out_ms: 98_304
            })
        );
    }

    #[test]
    fn lanes_stack_without_overlapping() {
        for (h, band) in [
            (68.0, Band::Detail),
            (46.0, Band::Detail),
            (34.0, Band::Detail),
            (240.0, Band::Detail),
            (34.0, Band::Overview),
            (20.0, Band::Overview),
        ] {
            let rect = Rect::from_min_size(pos2(10.0, 20.0), vec2(400.0, h));
            let l = CueLanes::new(rect, band);
            assert_eq!(l.marks.top(), rect.top());
            assert_eq!(l.marks.bottom(), l.wave.top());
            assert_eq!(l.wave.bottom(), l.foot.top());
            assert_eq!(l.foot.bottom(), rect.bottom());
            assert!(
                l.wave.height() >= h * 0.5 - 0.01,
                "{band:?} at {h}: the waveform keeps at least half"
            );
            assert!(l.badge <= l.marks.height() + 0.01);
        }
    }

    #[test]
    fn badges_hang_as_rbxport_hangs_them() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 68.0));
        let detail = CueLanes::new(rect, Band::Detail);
        let b = detail.badge_rect(100.0).unwrap();
        assert_eq!(b.center().x, 100.0, "centered on the cue in the detail");
        assert_eq!(b.bottom(), detail.wave.top(), "its last row the lane's");
        assert_eq!(detail.badge_rect(-50.0), None);
        let overview = CueLanes::new(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 34.0)),
            Band::Overview,
        );
        assert_eq!(
            overview.badge_rect(100.0).unwrap().left(),
            100.0,
            "left edge on the cue in the overview"
        );
        assert_eq!(
            overview.badge_rect(400.0).unwrap().right(),
            400.0,
            "pulled back inside at the end"
        );
        let tri = detail.memory_triangle(100.0).unwrap();
        assert_eq!(
            tri[2],
            pos2(100.0, detail.marks.top() + detail.badge),
            "points down at the cue"
        );
        assert!(
            tri[0].y < b.top(),
            "starts above the badge it shares a place with"
        );
        assert_eq!(
            overview.memory_triangle(0.0).unwrap()[0].x,
            0.0,
            "kept inside the overview"
        );
    }

    #[test]
    fn short_loops_still_show() {
        let l = CueLanes::new(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 34.0)),
            Band::Overview,
        );
        assert_eq!(l.span(10.2, 10.4), Some((10.2, 11.2)));
        assert_eq!(l.span(-20.0, 5.0), Some((0.0, 5.0)));
        assert_eq!(l.span(301.0, 320.0), None);
        assert_eq!(l.span(-20.0, -1.0), None);
    }

    /// The shapes `paint` adds, with where the waveform goes.
    fn painted(band: Band, paint: impl Fn(&Painter, &CueLanes)) -> (CueLanes, Vec<EShape>) {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 68.0));
        let lanes = CueLanes::new(rect, band);
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            paint(&ctx.layer_painter(LayerId::background()), &lanes)
        });
        (lanes, output.shapes.into_iter().map(|c| c.shape).collect())
    }

    #[test]
    fn markers_never_cover_the_waveform() {
        let list = CueList {
            entries: vec![
                cue(0, 1_000, None),
                cue(1, 1_000, None),
                cue(0, 2_000, Some(4_000)),
                cue(3, 5_000, Some(6_000)),
            ],
        };
        let marks = Marks {
            cues: Some(&list),
            deck_loop: Some(DeckLoop {
                in_ms: 2_000,
                out_ms: 4_000,
            }),
        };
        let x_at = |ms: i64| ms as f32 / 20.0;
        for band in [Band::Detail, Band::Overview] {
            let (lanes, shapes) = painted(band, |p, l| paint_cue_marks(p, l, &marks, &x_at));
            let solid: Vec<Rect> = shapes
                .iter()
                .filter(|s| !matches!(s, EShape::Text(_)))
                .map(EShape::visual_bounding_rect)
                .collect();
            assert_eq!(
                solid.len(),
                3 + 2 + 2,
                "{band:?}: three loop bars, two triangles, two badges"
            );
            for r in solid {
                assert!(
                    r.bottom() <= lanes.wave.top() + 0.01 || r.top() >= lanes.wave.bottom() - 0.01,
                    "{band:?}: {r:?} is over the waveform {:?}",
                    lanes.wave
                );
            }
            let letter = letter_font(lanes.badge_rect(100.0).unwrap()).size;
            assert!(letter < lanes.badge, "the letter fits its badge");
        }
    }

    #[test]
    fn loop_bands_are_painted_across_the_strip() {
        let list = CueList {
            entries: vec![cue(0, 2_000, Some(4_000))],
        };
        let marks = Marks {
            cues: Some(&list),
            deck_loop: None,
        };
        let (lanes, shapes) = painted(Band::Detail, |p, l| {
            paint_loop_bands(p, l, &marks, &|ms| ms as f32 / 20.0)
        });
        assert_eq!(shapes.len(), 1);
        let r = shapes[0].visual_bounding_rect();
        assert_eq!(
            (r.left(), r.right(), r.top(), r.bottom()),
            (100.0, 200.0, lanes.rect.top(), lanes.rect.bottom())
        );
    }
}
