//! Painting track visuals: the whole-track overview, the scrolling detail
//! waveform with its beat grid and cues (djay's waveform strip), rekordbox phrase
//! bands, the bar/beat indicator, key colors and decoded album art.
//!
//! Waveforms are always drawn in rekordbox's own colors, the way players draw
//! them in each WAVEFORM COLOR style: Blue (blue shading to cream), RGB, or
//! 3-Band (the low, mid and high bands, each point colored by the bands that
//! reach it). The drawing follows rbxport's, which matches the players'. Anything
//! layered with them (loops, phrases) is painted behind or beside the waveform,
//! never over it.

use super::cue_marks::{self, Band, CueLanes, DeckLoop, Marks};
use super::theme::{self, pal};
use beat_link::data::{
    SongStructure, WaveformBars, WaveformDetail, WaveformPreview, WaveformStyle, WAVE_SILENCE,
};
use beat_link::TrackData;
use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, Mesh, Painter, Rect, Shape, Stroke, StrokeKind,
    TextureHandle,
};
use std::collections::HashMap;
use std::sync::Arc;

/// Half-frames (waveform detail segments) per millisecond.
pub(super) const HALF_FRAMES_PER_MS: f64 = 0.15;

pub(super) fn rgb((r, g, b): (u8, u8, u8)) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Players that can show 3-Band waveforms.
const THREE_BAND_PLAYERS: [&str; 2] = ["CDJ-3000", "CDJ-3000X"];
/// Players from before RGB waveforms (nexus 2), which show only Blue.
const BLUE_ONLY_PLAYERS: [&str; 8] = [
    "CDJ-2000",
    "CDJ-900",
    "CDJ-2000NXS",
    "CDJ-900NXS",
    "XDJ-1000",
    "XDJ-700",
    "XDJ-R1",
    "XDJ-RX",
];

/// The WAVEFORM COLOR a player most likely shows, judged from its model name,
/// for when the media its track came from has not told us (see
/// `VirtualCdj::media_waveform_style`): 3-Band on CDJ-3000s, Blue on players
/// from before nexus 2, and RGB on the rest. RGB also covers nexus 2 players,
/// all-in-ones and virtual decks, whose sample tracks only have RGB waveforms.
pub fn player_style(model: &str) -> WaveformStyle {
    if THREE_BAND_PLAYERS.contains(&model) {
        WaveformStyle::ThreeBand
    } else if BLUE_ONLY_PLAYERS.contains(&model) {
        WaveformStyle::Blue
    } else {
        WaveformStyle::Rgb
    }
}

/// Add a waveform column's bars, outside in, as a one-point column mirrored
/// about `mid`, where a bar of full reach is `half` tall each way. Silence is a
/// one-point line along the middle, as players draw it.
pub(super) fn add_bars(mesh: &mut Mesh, x: f32, mid: f32, bars: &WaveformBars, half: f32) {
    if bars.iter().all(|b| b.reach <= 0.0) {
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(x, mid - 0.5), pos2(x + 1.0, mid + 0.5)),
            rgb(WAVE_SILENCE),
        );
        return;
    }
    for bar in bars.iter().filter(|b| b.reach > 0.0) {
        let h = (bar.reach * half).max(0.5);
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(x, mid - h), pos2(x + 1.0, mid + h)),
            rgb(bar.color),
        );
    }
}

/// The length of a track in milliseconds, from the best source available.
pub fn track_length_ms(track: &TrackData) -> Option<i64> {
    track
        .detail
        .as_ref()
        .map(|d| d.total_time())
        .filter(|t| *t > 0)
        .or_else(|| {
            track
                .metadata
                .as_ref()
                .map(|m| i64::from(m.duration) * 1000)
        })
        .filter(|t| *t > 0)
}

/// Draw the whole-track overview: a mirrored mini waveform in rekordbox's colors,
/// hot cue badges and memory cue heads in a lane above it, loops shaded behind
/// it with bars under it (see [`cue_marks`]), and the playhead. Pass
/// [`TrackData::preview_in`] to draw it the way a particular player does.
pub fn paint_overview(
    painter: &Painter,
    rect: Rect,
    preview: &WaveformPreview,
    fraction: Option<f64>,
    marks: Marks,
    length_ms: Option<i64>,
) {
    painter.rect_filled(rect, CornerRadius::same(3), pal::BG_WAVE);
    let lanes = CueLanes::new(rect, Band::Overview);
    // Without the track's length there is nowhere to put a marker.
    let length = length_ms.filter(|l| *l > 0);
    let marks = if length.is_some() {
        marks
    } else {
        Marks::default()
    };
    let x_at = |ms: i64| rect.left() + (ms as f32 / length.unwrap_or(1) as f32) * rect.width();
    cue_marks::paint_loop_bands(painter, &lanes, &marks, &x_at);
    let segments = preview.segment_count();
    let width = rect.width().max(1.0) as usize;
    let mid = lanes.wave.center().y;
    let half = (lanes.wave.height() / 2.0 - 1.0).max(1.0);
    let mut mesh = Mesh::default();
    for x in 0..width.min(segments.max(1) * width) {
        // Every segment under the point, so peaks survive squeezing.
        let first = x * segments / width;
        let last = ((x + 1) * segments / width).max(first + 1);
        if first >= segments {
            break;
        }
        add_bars(
            &mut mesh,
            rect.left() + x as f32,
            mid,
            &preview.bars(first..last),
            half,
        );
    }
    painter.add(Shape::mesh(mesh));
    cue_marks::paint_cue_marks(painter, &lanes, &marks, &x_at);
    if let Some(f) = fraction {
        let x = rect.left() + f.clamp(0.0, 1.0) as f32 * rect.width();
        painter.line_segment(
            [pos2(x, rect.top() - 1.0), pos2(x, rect.bottom() + 1.0)],
            Stroke::new(1.5_f32, Color32::WHITE),
        );
    }
}

/// The color djay gives a song section, for rekordbox phrase names.
fn phrase_color(label: &str) -> Color32 {
    let l = label.to_ascii_lowercase();
    if l.starts_with("intro") {
        pal::PHRASE_INTRO
    } else if l.starts_with("outro") {
        pal::PHRASE_OUTRO
    } else if l.starts_with("chorus") {
        pal::PHRASE_DROP
    } else if l.starts_with("up") || l.starts_with("bridge") {
        pal::PHRASE_BUILD
    } else {
        pal::PHRASE_GROOVE
    }
}

/// Draw the track's rekordbox phrases as labelled bands (like djay's section
/// chips under the overview). `beat_time` converts a beat number to milliseconds.
pub fn paint_phrases(
    painter: &Painter,
    rect: Rect,
    structure: &SongStructure,
    length_ms: i64,
    beat_time: impl Fn(i64) -> u64,
    current_beat: Option<i64>,
) {
    if length_ms <= 0 {
        return;
    }
    let x_for =
        |beat: i64| rect.left() + (beat_time(beat) as f32 / length_ms as f32) * rect.width();
    for (i, p) in structure.phrases.iter().enumerate() {
        let start = i64::from(p.beat);
        let end = i64::from(structure.phrase_end(i));
        let (x1, x2) = (x_for(start), x_for(end).min(rect.right()));
        if x2 <= x1 {
            continue;
        }
        let r = Rect::from_x_y_ranges(x1 + 0.5..=x2 - 0.5, rect.y_range());
        let label = structure.phrase_label(p);
        let color = phrase_color(label);
        let current = current_beat.map(|b| b >= start && b < end).unwrap_or(false);
        painter.rect_filled(
            r,
            CornerRadius::same(2),
            if current {
                color.gamma_multiply(0.55)
            } else {
                color.gamma_multiply(0.22)
            },
        );
        let text =
            painter.layout_no_wrap(label.to_string(), theme::display_font(9.5), Color32::WHITE);
        if text.size().x + 6.0 < r.width() {
            painter.galley(
                pos2(r.left() + 3.0, r.center().y - text.size().y / 2.0),
                text,
                if current { Color32::WHITE } else { color },
            );
        }
    }
}

/// Draw the scrolling detail waveform centered on `position_ms`, showing
/// `half_window_s` seconds either side, with beat grid, bar numbers, cues and
/// loops (the track's, and `deck_loop`, the one its deck is playing), the
/// current phrase and the playhead, the way a player set to show `style` draws
/// it, falling back to the closest style the track has.
pub fn paint_detail_in(
    painter: &Painter,
    rect: Rect,
    track: &TrackData,
    style: WaveformStyle,
    position_ms: f64,
    half_window_s: f32,
    deck_loop: Option<DeckLoop>,
) {
    paint_detail_waveform(
        painter,
        rect,
        track,
        track.detail_in(style),
        position_ms,
        half_window_s,
        deck_loop,
    );
}

fn paint_detail_waveform(
    painter: &Painter,
    rect: Rect,
    track: &TrackData,
    detail: Option<&WaveformDetail>,
    position_ms: f64,
    half_window_s: f32,
    deck_loop: Option<DeckLoop>,
) {
    painter.rect_filled(rect, CornerRadius::ZERO, pal::BG_WAVE);
    // A lane of cue markers above the waveform and a strip of loop bars under
    // it, so neither covers the waveform (see `cue_marks`).
    let lanes = CueLanes::new(rect, Band::Detail);
    let wave = lanes.wave;
    let marks = Marks {
        cues: track.cue_list.as_ref(),
        deck_loop,
    };
    let ms_per_px = f64::from(half_window_s) * 1000.0 / f64::from(rect.width() / 2.0);
    let center_x = rect.center().x;
    let x_at = |ms: f64| center_x + ((ms - position_ms) / ms_per_px) as f32;
    let x_at_ms = |ms: i64| x_at(ms as f64);
    let time_at = |x: f32| position_ms + f64::from(x - center_x) * ms_per_px;

    // Loops go behind the waveform so they never change its colors.
    cue_marks::paint_loop_bands(painter, &lanes, &marks, &x_at_ms);

    match detail {
        Some(detail) => {
            let frames = detail.frame_count() as f64;
            let mid = wave.center().y;
            let half = (wave.height() / 2.0 - 0.5).max(1.0);
            let mut mesh = Mesh::default();
            for x in rect.left().floor() as i32..rect.right().ceil() as i32 {
                let f0 = time_at(x as f32) * HALF_FRAMES_PER_MS;
                let f1 = time_at(x as f32 + 1.0) * HALF_FRAMES_PER_MS;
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
                add_bars(&mut mesh, x as f32, mid, &bars, half);
            }
            painter.add(Shape::mesh(mesh));
        }
        None => {
            painter.text(
                wave.center(),
                egui::Align2::CENTER_CENTER,
                "No detailed waveform for this track",
                theme::display_font(11.0),
                pal::WAVE_TEXT_FAINT,
            );
        }
    }

    // Beat grid: downbeats as lines across the waveform with bar numbers in
    // the cue lane above, beats as ticks at its edges.
    if let Some(grid) = &track.beat_grid {
        let start = time_at(rect.left()).max(0.0) as u64;
        let end = time_at(rect.right()).max(0.0);
        let mut beat = grid.find_beat_at_time(start).max(1);
        let count = grid.beat_count() as i64;
        let label_bars = ms_per_px < 40.0;
        while beat <= count {
            let t = grid.time_within_track(beat) as f64;
            if t > end {
                break;
            }
            let x = x_at(t);
            if x >= rect.left() {
                if grid.beat_within_bar(beat) == 1 {
                    painter.line_segment(
                        [pos2(x, wave.top()), pos2(x, wave.bottom())],
                        Stroke::new(1.0_f32, pal::DOWNBEAT),
                    );
                    if label_bars {
                        painter.text(
                            pos2(x + 3.0, lanes.marks.top()),
                            egui::Align2::LEFT_TOP,
                            grid.bar_number(beat).to_string(),
                            theme::display_font(9.5),
                            pal::BAR_NUMBER,
                        );
                    }
                } else {
                    let tick = wave.height() * 0.12;
                    painter.line_segment(
                        [pos2(x, wave.top()), pos2(x, wave.top() + tick)],
                        Stroke::new(1.0_f32, pal::BEAT),
                    );
                    painter.line_segment(
                        [pos2(x, wave.bottom() - tick), pos2(x, wave.bottom())],
                        Stroke::new(1.0_f32, pal::BEAT),
                    );
                }
            }
            beat += 1;
        }

        // The current phrase, named at the playhead (as djay does).
        if let Some(structure) = &track.song_structure {
            let b = grid.find_beat_at_time(position_ms.max(0.0) as u64);
            if let Some((_, p)) = structure.phrase_at_beat(b) {
                let label = structure.phrase_label(p);
                let g = painter.layout_no_wrap(
                    label.to_string(),
                    theme::display_font(9.5),
                    Color32::WHITE,
                );
                let tag = Rect::from_min_size(
                    pos2(center_x + 4.0, rect.top() + 2.0),
                    g.size() + vec2(8.0, 3.0),
                );
                painter.rect_filled(
                    tag,
                    CornerRadius::same(2),
                    phrase_color(label).gamma_multiply(0.85),
                );
                painter.galley(tag.min + vec2(4.0, 1.5), g, Color32::WHITE);
            }
        }
    }

    // Hot cue badges and memory cue triangles in the lane, loop bars under.
    cue_marks::paint_cue_marks(painter, &lanes, &marks, &x_at_ms);

    // Playhead.
    painter.line_segment(
        [pos2(center_x, rect.top()), pos2(center_x, rect.bottom())],
        Stroke::new(1.5_f32, Color32::WHITE),
    );
    let (t, b) = (rect.top(), rect.bottom());
    painter.add(Shape::convex_polygon(
        vec![
            pos2(center_x - 5.0, t),
            pos2(center_x + 5.0, t),
            pos2(center_x, t + 6.0),
        ],
        Color32::WHITE,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        vec![
            pos2(center_x - 5.0, b),
            pos2(center_x + 5.0, b),
            pos2(center_x, b - 6.0),
        ],
        Color32::WHITE,
        Stroke::NONE,
    ));
}

/// Four squares showing the beat within the bar, the current one lit.
pub fn paint_beat_indicator(painter: &Painter, rect: Rect, beat_within_bar: u8) {
    let gap = 3.0;
    let w = (rect.width() - gap * 3.0) / 4.0;
    for i in 0..4u8 {
        let r = Rect::from_min_size(
            pos2(rect.left() + f32::from(i) * (w + gap), rect.top()),
            vec2(w, rect.height()),
        );
        if beat_within_bar == i + 1 {
            painter.rect_filled(
                r,
                CornerRadius::same(2),
                if i == 0 {
                    pal::DOWNBEAT_SOLID
                } else {
                    pal::TEXT.get().gamma_multiply(0.82)
                },
            );
        } else {
            painter.rect_stroke(
                r,
                CornerRadius::same(2),
                Stroke::new(1.0_f32, pal::BG_CONTROL_ACTIVE),
                StrokeKind::Inside,
            );
        }
    }
}

/// Where a key sits on the Camelot wheel: (number 1-12, minor?). Accepts Camelot
/// codes ("8A") and note names ("Am", "F#m", "Db", "Bbmin").
pub fn camelot(label: &str) -> Option<(u8, bool)> {
    let s = label.trim();
    if let Some(minor) = s
        .strip_suffix(['A', 'a'])
        .map(|n| (n, true))
        .or_else(|| s.strip_suffix(['B', 'b']).map(|n| (n, false)))
    {
        if let Ok(n) = minor.0.parse::<u8>() {
            return (1..=12).contains(&n).then_some((n, minor.1));
        }
    }
    let mut chars = s.chars();
    let base = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest: String = chars.collect();
    let (shift, quality) = if let Some(r) = rest.strip_prefix(['#', '♯']) {
        (1, r)
    } else if let Some(r) = rest.strip_prefix(['b', '♭']) {
        (-1, r)
    } else {
        (0, rest.as_str())
    };
    let q = quality.trim().to_ascii_lowercase();
    let minor = q.starts_with('m') && !q.starts_with("maj");
    let pc: i32 = (base + shift + 12) % 12;
    let n = if minor {
        (7 + (pc - 9) * 7).rem_euclid(12) + 1
    } else {
        (7 + pc * 7).rem_euclid(12) + 1
    };
    Some((n as u8, minor))
}

/// The color djay uses for a key, from its position on the Camelot wheel.
pub fn key_color(label: &str) -> Color32 {
    match camelot(label) {
        Some((n, _)) => egui::ecolor::Hsva::new(
            ((157.0 - f32::from(n - 1) * 30.0).rem_euclid(360.0)) / 360.0,
            0.85,
            0.95,
            1.0,
        )
        .into(),
        None => pal::TEXT_DIM.get(),
    }
}

/// Decoded album art, cached by track.
#[derive(Default)]
pub struct ArtCache {
    textures: HashMap<(usize, usize), Option<TextureHandle>>,
}

impl ArtCache {
    /// The texture for a track's artwork, decoding it the first time it is seen.
    pub fn get(&mut self, ctx: &egui::Context, track: &Arc<TrackData>) -> Option<TextureHandle> {
        let bytes = track.artwork.as_ref()?;
        let key = (Arc::as_ptr(track) as usize, bytes.len());
        if self.textures.len() > 64 {
            self.textures.clear();
        }
        self.textures
            .entry(key)
            .or_insert_with(|| {
                let img = image::load_from_memory(bytes).ok()?.to_rgba8();
                let size = [img.width() as usize, img.height() as usize];
                let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
                Some(ctx.load_texture(
                    format!("art-{}-{}", key.0, key.1),
                    color,
                    egui::TextureOptions::LINEAR,
                ))
            })
            .clone()
    }
}

/// Paint artwork, or djay's dashed placeholder with a note.
pub fn paint_art(painter: &Painter, rect: Rect, texture: Option<&TextureHandle>) {
    match texture {
        Some(t) => {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.add(
                egui::epaint::RectShape::filled(rect, CornerRadius::same(4), Color32::WHITE)
                    .with_texture(t.id(), uv),
            );
        }
        None => {
            painter.rect_filled(rect, CornerRadius::same(4), pal::BG_CONTROL);
            painter.rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.0_f32, pal::SEPARATOR_STRONG),
                StrokeKind::Inside,
            );
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "♫",
                theme::display_font(rect.height() * 0.42),
                pal::TEXT_DIM.get(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{camelot, player_style};
    use beat_link::data::WaveformStyle;

    #[test]
    fn players_show_the_richest_waveform_style_their_model_offers() {
        assert_eq!(player_style("CDJ-3000X"), WaveformStyle::ThreeBand);
        assert_eq!(player_style("CDJ-3000"), WaveformStyle::ThreeBand);
        assert_eq!(player_style("CDJ-2000NXS2"), WaveformStyle::Rgb);
        assert_eq!(player_style("XDJ-1000MK2"), WaveformStyle::Rgb);
        assert_eq!(player_style("CDJ-2000NXS"), WaveformStyle::Blue);
        assert_eq!(player_style("XDJ-1000"), WaveformStyle::Blue);
        assert_eq!(
            player_style("Simulated CDJ"),
            WaveformStyle::Rgb,
            "virtual decks' sample tracks are RGB"
        );
    }

    #[test]
    fn camelot_reads_codes_and_note_names() {
        assert_eq!(camelot("8A"), Some((8, true)));
        assert_eq!(camelot("12B"), Some((12, false)));
        assert_eq!(camelot("Am"), Some((8, true)));
        assert_eq!(camelot("C"), Some((8, false)));
        assert_eq!(camelot("G"), Some((9, false)));
        assert_eq!(camelot("Abm"), Some((1, true)));
        assert_eq!(camelot("F#m"), Some((11, true)));
        assert_eq!(camelot("Db"), Some((3, false)));
        assert_eq!(camelot("B"), Some((1, false)));
        assert_eq!(camelot("Bbmin"), Some((3, true)));
        assert_eq!(camelot("13A"), None);
        assert_eq!(camelot(""), None);
        assert_eq!(camelot("Xm"), None);
    }
}
