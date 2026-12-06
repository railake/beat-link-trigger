//! Mixer hardware painted with the egui painter, in the colors of a black DJM
//! panel: knobs, rotary selectors, rubber buttons, faders, slide switches, LED
//! meters, jacks and the screen. The parts with depth (knobs, fader caps,
//! buttons, lenses, jacks, screws) are shaded per pixel by [`sprites`] under one
//! light from the upper left, so they cast soft shadows on the panel; lit LEDs
//! spill light around them. The panel stays black in both appearances, as the
//! waveform strip does. A product-photo surface uses [`Canvas::faceplate`] so
//! live controls composite over the photo without a synthetic powder coat.
//!
//! Positions are given in panel units (see [`Canvas`]), so one layout scales to
//! any width. A control the mixer has not reported is drawn without a position
//! (a knob without a pointer, a fader without a cap), never at a guessed one.

// Painting a control takes its position, size and state.
#![allow(clippy::too_many_arguments)]

mod sprites;

use super::theme;
use eframe::egui::epaint::{Mesh, RectShape};
use eframe::egui::{
    vec2, Align2, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind,
    TextureHandle, Vec2,
};
use sprites::{Part, Sprites, GRAIN_TILE, PIXEL_TILE};
use std::cell::Cell;
use std::f32::consts::PI;
use std::time::{Duration, Instant};

/// How long a control glows after it changes.
pub const GLOW: Duration = Duration::from_millis(700);

/// How far knobs turn either side of straight up (270° in all, as on DJMs).
pub const SWEEP: f32 = 0.75 * PI;

/// The panel's fixed colors.
pub mod hw {
    use eframe::egui::Color32;

    pub const PANEL: Color32 = Color32::from_rgb(0x1a, 0x1b, 0x1d);
    /// Printed lines between sections.
    pub const LINE: Color32 = Color32::from_rgb(0x46, 0x48, 0x4d);
    /// Printed labels.
    pub const SILK: Color32 = Color32::from_rgb(0xe4, 0xe5, 0xe6);
    pub const SILK_DIM: Color32 = Color32::from_rgb(0x9a, 0x9c, 0xa1);
    /// The white line printed on knobs and fader caps.
    pub const POINTER: Color32 = Color32::from_rgb(0xf3, 0xf3, 0xee);
    pub const LED_GREEN: Color32 = Color32::from_rgb(0x3d, 0xe0, 0x5a);
    pub const LED_ORANGE: Color32 = Color32::from_rgb(0xff, 0x9a, 0x1f);
    pub const LED_RED: Color32 = Color32::from_rgb(0xff, 0x33, 0x40);
    pub const LED_BLUE: Color32 = Color32::from_rgb(0x3d, 0xa9, 0xff);
    pub const LED_WHITE: Color32 = Color32::from_rgb(0xe9, 0xef, 0xff);
    pub const SCREEN: Color32 = Color32::from_rgb(0x06, 0x09, 0x0e);
    /// The recess around fader slots and switches.
    pub const WELL: Color32 = Color32::from_rgb(0x0c, 0x0c, 0x0e);
    /// The ring a control shows for a moment after it changes.
    pub const CHANGED: Color32 = Color32::from_rgb(0x3d, 0xa9, 0xff);
}

/// How strongly a control glows: 1 just after it changed, fading to 0.
pub fn glow(changed: Option<Instant>, now: Instant) -> f32 {
    changed.map_or(0.0, |t| {
        1.0 - (now.saturating_duration_since(t).as_secs_f32() / GLOW.as_secs_f32()).min(1.0)
    })
}

/// Which of three switch positions a 7-bit value means (0, 64 and 127 are sent).
pub fn three_way_position(value: u16) -> usize {
    match value {
        0..=31 => 0,
        32..=95 => 1,
        _ => 2,
    }
}

/// A point at `angle` (radians clockwise from straight up) on a circle.
pub fn polar(center: Pos2, radius: f32, angle: f32) -> Pos2 {
    center + vec2(angle.sin(), -angle.cos()) * radius
}

/// `count` angles spread evenly from `-spread` to `spread`.
pub fn spread_angles(count: usize, spread: f32) -> Vec<f32> {
    match count {
        0 => Vec::new(),
        1 => vec![0.0],
        n => (0..n)
            .map(|i| -spread + 2.0 * spread * i as f32 / (n - 1) as f32)
            .collect(),
    }
}

/// `a` moved toward `b` by `t` (0–1), in gamma space.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_premultiplied(
        m(a.r(), b.r()),
        m(a.g(), b.g()),
        m(a.b(), b.b()),
        m(a.a(), b.a()),
    )
}

fn rgb(c: Color32) -> [u8; 3] {
    [c.r(), c.g(), c.b()]
}

/// How a knob looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnobStyle {
    /// A small smooth knob (trim, mic, booth, headphones).
    Plain,
    /// A rubber-gripped knob with a ribbed edge (EQ, level, parameters).
    Ribbed,
}

/// Panel units mapped onto the screen: `pos(x, y)` is `x` units right and `y`
/// units down from the panel's corner, and `len(u)` is `u` units in points.
pub struct Canvas<'a> {
    pub painter: &'a Painter,
    origin: Pos2,
    scale: f32,
    sprites: Sprites,
    /// Set by [`Self::faceplate`]: skip opaque powder-coat wells and silk that
    /// would cover recesses already in the product photo.
    photo: Cell<bool>,
}

impl<'a> Canvas<'a> {
    pub fn new(painter: &'a Painter, origin: Pos2, scale: f32) -> Self {
        Canvas {
            painter,
            origin,
            scale,
            sprites: Sprites::of(painter.ctx()),
            photo: Cell::new(false),
        }
    }

    /// Whether live controls should leave the photo's wells and silk alone.
    fn on_photo(&self) -> bool {
        self.photo.get()
    }

    /// Opaque fill under a live control so the photo's static part cannot show
    /// through the sprite's soft edge. Sized to the control body only — never
    /// a powder-coat disc outside it.
    fn occlude_disc(&self, center: Pos2, radius: f32) {
        if !self.on_photo() {
            return;
        }
        self.painter
            .circle_filled(center, radius, Color32::from_rgb(0x18, 0x19, 0x1b));
    }

    /// Same as [`Self::occlude_disc`] for a rectangular control body.
    fn occlude_rect(&self, rect: Rect, corner: CornerRadius) {
        if !self.on_photo() {
            return;
        }
        self.painter
            .rect_filled(rect, corner, Color32::from_rgb(0x18, 0x19, 0x1b));
    }

    pub fn pos(&self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y) * self.scale
    }

    pub fn len(&self, units: f32) -> f32 {
        units * self.scale
    }

    /// A rectangle of `w` × `h` units centered on (`x`, `y`).
    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_center_size(self.pos(x, y), vec2(w, h) * self.scale)
    }

    /// A rectangle from (`x0`, `y0`) to (`x1`, `y1`) in units.
    pub fn span(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect::from_min_max(self.pos(x0, y0), self.pos(x1, y1))
    }

    /// Printed text, `size` units tall, anchored at (`x`, `y`) by `align`.
    pub fn text(
        &self,
        x: f32,
        y: f32,
        text: &str,
        size: f32,
        color: Color32,
        align: Align2,
    ) -> Rect {
        self.text_at(self.pos(x, y), text, size, color, align)
    }

    pub fn text_at(&self, at: Pos2, text: &str, size: f32, color: Color32, align: Align2) -> Rect {
        let font = theme::display_font(self.len(size));
        // Silk-screen on powder coat: a dark print slightly below-right, a faint
        // highlight on the print's lit edge, then the ink itself.
        let d = (self.len(0.18)).max(0.45);
        self.painter.text(
            at + vec2(d * 0.55, d * 0.7),
            align,
            text,
            font.clone(),
            Color32::from_black_alpha(90),
        );
        self.painter.text(
            at + vec2(-d * 0.35, -d * 0.45),
            align,
            text,
            font.clone(),
            Color32::from_white_alpha(18),
        );
        self.painter.text(at, align, text, font, color)
    }

    /// A printed line between two points (silk ink with a faint emboss).
    pub fn line(&self, from: (f32, f32), to: (f32, f32), color: Color32) {
        let a = self.pos(from.0, from.1);
        let b = self.pos(to.0, to.1);
        let width = self.len(0.4).max(1.0);
        let d = (self.len(0.18)).max(0.4);
        self.painter.line_segment([a + vec2(d * 0.4, d * 0.55), b + vec2(d * 0.4, d * 0.55)], Stroke::new(width, Color32::from_black_alpha(70)));
        self.painter.line_segment([a + vec2(-d * 0.3, -d * 0.4), b + vec2(-d * 0.3, -d * 0.4)], Stroke::new(width * 0.7, Color32::from_white_alpha(16)));
        self.painter.line_segment([a, b], Stroke::new(width, color));
    }

    fn radius(&self, units: f32) -> CornerRadius {
        CornerRadius::same(self.len(units).round().clamp(0.0, 255.0) as u8)
    }

    /// A square around a circle.
    fn disc(center: Pos2, radius: f32) -> Rect {
        Rect::from_center_size(center, Vec2::splat(2.0 * radius))
    }

    /// The ring a control shows for a moment after it changes.
    fn changed_ring(&self, center: Pos2, radius: f32, glow: f32) {
        if glow > 0.0 {
            self.painter.circle_stroke(
                center,
                radius,
                Stroke::new(self.len(1.0).max(1.5), hw::CHANGED.gamma_multiply(glow)),
            );
        }
    }

    fn changed_frame(&self, rect: Rect, glow: f32) {
        if glow > 0.0 {
            let stroke = Stroke::new(self.len(0.9).max(1.5), hw::CHANGED.gamma_multiply(glow));
            self.painter.rect_stroke(
                rect.expand(self.len(1.2)),
                self.radius(1.6),
                stroke,
                StrokeKind::Outside,
            );
        }
    }

    /// Light from a lit LED spilling over the panel around `rect` (added to
    /// what is there, as light is).
    fn bloom(&self, rect: Rect, corner: f32, led: Color32, strength: f32) {
        let spread = self.len(4.0).max(4.0);
        let shape = RectShape::filled(
            rect.expand(spread * 0.15),
            CornerRadius::same((corner + spread * 0.5).min(255.0) as u8),
            led.gamma_multiply(0.34 * strength).additive(),
        )
        .with_blur_width(spread * 1.8);
        self.painter.add(shape);
    }

    /// A rectangle shaded from `top` to `bottom`.
    fn gradient(&self, rect: Rect, top: Color32, bottom: Color32) {
        let mut mesh = Mesh::default();
        mesh.colored_vertex(rect.left_top(), top);
        mesh.colored_vertex(rect.right_top(), top);
        mesh.colored_vertex(rect.right_bottom(), bottom);
        mesh.colored_vertex(rect.left_bottom(), bottom);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        self.painter.add(Shape::mesh(mesh));
    }

    /// A knob of radius `r` units with its scale dots. `value` is 0–1, or
    /// `None` while unknown (no pointer). `centered` marks the detent at 12.
    pub fn knob(
        &self,
        x: f32,
        y: f32,
        r: f32,
        value: Option<f32>,
        style: KnobStyle,
        centered: bool,
        glow: f32,
    ) -> Rect {
        let center = self.pos(x, y);
        let radius = self.len(r);
        self.well(center, radius * 1.08);
        // Raised silk dots around the travel (photo already has them).
        let dot_ring = radius + self.len(2.3);
        if !self.on_photo() {
            for (i, angle) in spread_angles(11, SWEEP).into_iter().enumerate() {
                let big = i == 0 || i == 10 || (centered && i == 5);
                let at = polar(center, dot_ring, angle);
                let rad = self.len(if big { 0.55 } else { 0.35 }).max(0.7);
                self.painter.circle_filled(
                    at + vec2(rad * 0.15, rad * 0.25),
                    rad,
                    Color32::from_black_alpha(110),
                );
                self.painter.circle_filled(at, rad, hw::SILK_DIM);
                self.painter.circle_filled(
                    at - vec2(rad * 0.25, rad * 0.35),
                    rad * 0.35,
                    Color32::from_white_alpha(40),
                );
            }
        }
        let ribbed = style == KnobStyle::Ribbed;
        self.occlude_disc(center, radius);
        self.sprites.paint(
            self.painter,
            Part::Knob { ribbed },
            Self::disc(center, radius),
        );
        if let Some(v) = value {
            self.pointer(
                center,
                radius,
                -SWEEP + 2.0 * SWEEP * v.clamp(0.0, 1.0),
                ribbed,
            );
        }
        self.changed_ring(center, dot_ring + self.len(1.0), glow);
        Self::disc(center, dot_ring)
    }

    /// The shallow recess a knob or selector sits in: a darker ring and a thin
    /// lit lip on the side toward the light. Skipped on a photo plate — the
    /// product shot already shows those wells.
    fn well(&self, center: Pos2, radius: f32) {
        if self.on_photo() {
            return;
        }
        let rim = radius + self.len(0.55).max(0.8);
        self.painter.circle_filled(
            center + vec2(radius * 0.04, radius * 0.08),
            rim,
            Color32::from_black_alpha(70),
        );
        self.painter
            .circle_filled(center, rim, Color32::from_rgb(0x12, 0x12, 0x14));
        self.painter.circle_stroke(
            center,
            rim - self.len(0.15).max(0.4),
            Stroke::new(self.len(0.35).max(0.8), Color32::from_white_alpha(22)),
        );
        self.painter.circle_stroke(
            center,
            rim,
            Stroke::new(self.len(0.3).max(0.7), Color32::from_black_alpha(160)),
        );
        // Lit lip toward the upper left.
        let lip = Stroke::new(self.len(0.35).max(0.8), Color32::from_white_alpha(38));
        self.painter.line_segment(
            [
                polar(center, rim * 0.98, -2.4),
                polar(center, rim * 0.98, -0.9),
            ],
            lip,
        );
    }

    /// The white line printed across a knob's top and down its side.
    fn pointer(&self, center: Pos2, radius: f32, angle: f32, ribbed: bool) {
        let top = if ribbed { 0.62 } else { 0.74 };
        let width = (radius * 0.12).max(1.3);
        let paint = hw::POINTER;
        let along = vec2(angle.sin(), -angle.cos());
        let across = vec2(-along.y, along.x) * (width * 0.22);
        // Soft recess under the print.
        self.painter.line_segment(
            [
                center + along * radius * 0.14 + across + vec2(0.4, 0.5),
                center + along * radius * 0.96 + across + vec2(0.4, 0.5),
            ],
            Stroke::new(width * 1.05, Color32::from_black_alpha(90)),
        );
        self.painter.line_segment(
            [
                polar(center, radius * 0.14, angle),
                polar(center, radius * top, angle),
            ],
            Stroke::new(width, paint),
        );
        // Where the line turns down over the chamfer and skirt it catches less light.
        self.painter.line_segment(
            [
                polar(center, radius * top, angle),
                polar(center, radius * 0.96, angle),
            ],
            Stroke::new(width * 0.92, mix(paint, Color32::from_gray(0x90), 0.35)),
        );
        self.painter.line_segment(
            [
                polar(center, radius * 0.16, angle) - across * 0.6,
                polar(center, radius * top * 0.92, angle) - across * 0.6,
            ],
            Stroke::new(width * 0.28, Color32::from_white_alpha(50)),
        );
    }

    /// A rotary selector (input select, Beat FX select): a knob with a bar
    /// pointer and its positions printed around it, the chosen one brighter.
    /// The labels sit `label_r` units from the center.
    pub fn selector(
        &self,
        x: f32,
        y: f32,
        r: f32,
        label_r: f32,
        labels: &[(&str, f32)],
        chosen: Option<usize>,
        label_size: f32,
        glow: f32,
    ) -> Rect {
        let center = self.pos(x, y);
        let radius = self.len(r);
        self.well(center, radius * 1.06);
        let mut bounds = Self::disc(center, radius);
        // Photo silk already names the stops; only redraw for the painted plate.
        if !self.on_photo() {
            for (i, (text, angle)) in labels.iter().enumerate() {
                let lit = chosen == Some(i);
                let at = polar(center, self.len(label_r), *angle);
                let align = if *angle < -0.2 {
                    Align2::RIGHT_CENTER
                } else if *angle > 0.2 {
                    Align2::LEFT_CENTER
                } else {
                    Align2::CENTER_BOTTOM
                };
                let color = if lit { hw::LED_WHITE } else { hw::SILK_DIM };
                let r = self.text_at(at, text, label_size, color, align);
                if lit && glow > 0.0 {
                    self.painter.rect_filled(
                        r.expand(self.len(0.4)),
                        self.radius(0.6),
                        hw::CHANGED.gamma_multiply(0.45 * glow),
                    );
                    self.text_at(at, text, label_size, hw::LED_WHITE, align);
                }
                bounds = bounds.union(r);
            }
        }
        self.occlude_disc(center, radius);
        self.sprites.paint(
            self.painter,
            Part::Knob { ribbed: false },
            Self::disc(center, radius),
        );
        if let Some(angle) = chosen.and_then(|i| labels.get(i)).map(|(_, a)| *a) {
            self.selector_bar(center, radius, angle);
        }
        self.changed_ring(center, radius + self.len(1.2), glow);
        bounds
    }

    /// The raised bar across a selector's top, its pointing end marked white.
    fn selector_bar(&self, center: Pos2, radius: f32, angle: f32) {
        let along = vec2(angle.sin(), -angle.cos());
        let across = vec2(-along.y, along.x);
        let (half_len, half_w) = (radius * 0.9, radius * 0.24);
        let corners = |c: Pos2| {
            vec![
                c - along * half_len - across * half_w,
                c + along * half_len - across * half_w,
                c + along * half_len + across * half_w,
                c - along * half_len + across * half_w,
            ]
        };
        let soft = center + vec2(radius * 0.08, radius * 0.16);
        self.painter.add(Shape::convex_polygon(corners(soft), Color32::from_black_alpha(90), Stroke::NONE));
        let shadow = center + vec2(radius * 0.05, radius * 0.10);
        self.painter.add(Shape::convex_polygon(corners(shadow), Color32::from_black_alpha(160), Stroke::NONE));
        // Beveled body: dark sides, a lighter crown toward the light.
        self.painter.add(Shape::convex_polygon(corners(center), Color32::from_rgb(0x1c, 0x1d, 0x20), Stroke::NONE));
        let mut crown = corners(center - vec2(radius * 0.02, radius * 0.04));
        for p in &mut crown {
            *p = center + (*p - center) * 0.78;
        }
        self.painter.add(Shape::convex_polygon(crown, Color32::from_rgb(0x2c, 0x2d, 0x31), Stroke::NONE));
        let lit_side = if across.dot(vec2(-0.5, -0.86)) > 0.0 { 1.0 } else { -1.0 };
        let edge = |side: f32, color: Color32, width: f32| {
            let o = across * half_w * side * 0.82;
            self.painter.line_segment(
                [center - along * half_len * 0.92 + o, center + along * half_len * 0.92 + o],
                Stroke::new(width, color),
            );
        };
        edge(lit_side, Color32::from_white_alpha(58), (radius * 0.08).max(0.9));
        edge(-lit_side, Color32::from_black_alpha(140), (radius * 0.07).max(0.8));
        self.painter.circle_filled(center - along * half_len * 0.88, (radius * 0.08).max(0.8), Color32::from_white_alpha(28));
        self.painter.line_segment(
            [center + along * radius * 0.10, center + along * radius * 0.84],
            Stroke::new((radius * 0.12).max(1.2), hw::POINTER),
        );
        self.painter.line_segment(
            [center + along * radius * 0.12 - across * half_w * 0.25, center + along * radius * 0.78 - across * half_w * 0.25],
            Stroke::new((radius * 0.04).max(0.6), Color32::from_white_alpha(40)),
        );
    }

    /// A rubber button, `w` × `h` units, lit in `led` when on. A label with a
    /// newline is printed on two lines.
    pub fn button(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        on: Option<bool>,
        led: Color32,
        glow: f32,
    ) -> Rect {
        let rect = self.rect(x, y, w, h);
        let lit = on == Some(true);
        self.occlude_rect(rect, self.radius(h.min(w) * 0.22));
        self.sprites
            .paint(self.painter, Part::Button { led: rgb(led), lit }, rect);
        if lit {
            self.bloom(rect, self.len(h.min(w) * 0.2), led, 1.0);
        }
        let color = match on {
            Some(true) => Color32::from_rgba_premultiplied(0x16, 0x12, 0x10, 0xd8),
            Some(false) => hw::SILK,
            None => hw::SILK_DIM,
        };
        let lines: Vec<&str> = label.lines().collect();
        let size = if lines.len() > 1 {
            h * 0.3
        } else {
            (h * 0.42).min(w / (label.len().max(3) as f32 * 0.62))
        };
        for (i, line) in lines.iter().enumerate() {
            let dy = (i as f32 - (lines.len() as f32 - 1.0) / 2.0) * size * 1.05;
            self.text_at(
                rect.center() + vec2(0.0, self.len(dy)),
                line,
                size,
                color,
                Align2::CENTER_CENTER,
            );
        }
        self.changed_frame(rect, glow);
        rect
    }

    /// A round button (TAP, MIC ON, Beat FX ON/OFF): a lens in a black bezel,
    /// lit in `led` when on.
    pub fn round_button(
        &self,
        x: f32,
        y: f32,
        r: f32,
        label: &str,
        on: Option<bool>,
        led: Color32,
        glow: f32,
    ) -> Rect {
        let center = self.pos(x, y);
        let radius = self.len(r);
        let lit = on == Some(true);
        let body = Self::disc(center, radius * 1.14);
        self.occlude_disc(center, radius * 1.14);
        self.sprites
            .paint(self.painter, Part::Lens { led: rgb(led), lit }, body);
        if lit {
            self.bloom(Self::disc(center, radius), radius, led, 1.3);
        }
        if !label.is_empty() {
            let color = if lit {
                Color32::from_rgba_premultiplied(0x16, 0x12, 0x10, 0xd8)
            } else {
                hw::SILK
            };
            self.text_at(
                center,
                label,
                (r * 0.62).min(4.8),
                color,
                Align2::CENTER_CENTER,
            );
        }
        self.changed_ring(center, radius * 1.14 + self.len(1.0), glow);
        Rect::from_center_size(center, vec2(2.4 * radius, 2.4 * radius))
    }

    /// A small indicator LED, `w` × `h` units.
    pub fn indicator(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        on: Option<bool>,
        led: Color32,
    ) -> Rect {
        let rect = self.rect(x, y, w, h);
        self.led(rect, on == Some(true), led);
        rect
    }

    /// An LED behind its little window in the panel: dark but tinted when off,
    /// burning toward white at its core when on.
    fn led(&self, rect: Rect, lit: bool, led: Color32) {
        let corner = self.radius(0.5);
        let bezel = rect.expand(self.len(0.45).max(0.9));
        self.painter.rect_filled(
            bezel.translate(vec2(0.0, self.len(0.25))),
            self.radius(0.9),
            Color32::from_black_alpha(140),
        );
        self.painter
            .rect_filled(bezel, self.radius(0.9), Color32::from_rgb(0x08, 0x08, 0x09));
        self.painter.line_segment(
            [
                bezel.left_top() + vec2(1.0, 0.5),
                bezel.right_top() - vec2(1.0, -0.5),
            ],
            Stroke::new(1.0_f32, Color32::from_white_alpha(28)),
        );
        if lit {
            self.painter.rect_filled(rect, corner, led);
            let core = rect.shrink2(vec2(rect.width() * 0.18, rect.height() * 0.22));
            self.gradient(
                core,
                mix(led, Color32::WHITE, 0.55),
                mix(led, Color32::WHITE, 0.15),
            );
            self.bloom(rect, self.len(0.5), led, 1.05);
        } else {
            self.painter.rect_filled(
                rect,
                corner,
                mix(led, Color32::from_rgb(0x0c, 0x0c, 0x0d), 0.86),
            );
            self.painter.rect_filled(
                rect.shrink2(vec2(rect.width() * 0.15, rect.height() * 0.2)),
                corner,
                mix(led, Color32::BLACK, 0.55).gamma_multiply(0.35),
            );
        }
        // Glass window: top glint and a soft side reflection.
        let glint = Rect::from_min_max(
            rect.left_top(),
            rect.right_top() + vec2(0.0, (rect.height() * 0.32).max(0.6)),
        );
        self.painter.rect_filled(
            glint,
            corner,
            Color32::from_white_alpha(if lit { 58 } else { 16 }),
        );
        let side = Rect::from_min_max(
            rect.left_top(),
            Pos2::new(rect.left() + rect.width() * 0.28, rect.bottom()),
        );
        self.painter.rect_filled(
            side,
            corner,
            Color32::from_white_alpha(if lit { 18 } else { 8 }),
        );
    }

    /// A slot a fader travels in: a molded recess, a brushed metal rail, and
    /// the dark slit the cap's stem rides in. On a photo plate the recess is
    /// already in the shot — only the rail and slit are drawn.
    fn slot(&self, slot: Rect, vertical: bool) {
        let hairline = self.len(0.35).max(1.0);
        if !self.on_photo() {
            let well = slot.expand(self.len(1.35));
            let corner = self.radius(1.4);
            self.painter.add(
                RectShape::filled(
                    well.translate(vec2(0.0, self.len(0.35))),
                    corner,
                    Color32::from_black_alpha(120),
                )
                .with_blur_width(self.len(1.6)),
            );
            self.painter.rect_filled(well, corner, hw::WELL);
            // Soft bevel: lit wall opposite the light, dark wall toward it.
            let lit = Stroke::new(hairline, Color32::from_white_alpha(36));
            let dark = Stroke::new(hairline, Color32::from_black_alpha(210));
            if vertical {
                self.gradient(
                    well,
                    Color32::from_rgb(0x14, 0x14, 0x16),
                    Color32::from_rgb(0x0a, 0x0a, 0x0c),
                );
                self.painter.line_segment(
                    [
                        well.right_top() + vec2(0.0, 1.0),
                        well.right_bottom() - vec2(0.0, 1.0),
                    ],
                    lit,
                );
                self.painter.line_segment(
                    [
                        well.left_top() + vec2(0.0, 1.0),
                        well.left_bottom() - vec2(0.0, 1.0),
                    ],
                    dark,
                );
                self.painter.line_segment(
                    [
                        well.left_top() + vec2(1.0, 0.0),
                        well.right_top() - vec2(1.0, 0.0),
                    ],
                    Stroke::new(hairline, Color32::from_white_alpha(20)),
                );
            } else {
                self.gradient(
                    well,
                    Color32::from_rgb(0x13, 0x13, 0x15),
                    Color32::from_rgb(0x0b, 0x0b, 0x0d),
                );
                self.painter.line_segment(
                    [
                        well.left_bottom() + vec2(1.0, 0.0),
                        well.right_bottom() - vec2(1.0, 0.0),
                    ],
                    lit,
                );
                self.painter.line_segment(
                    [
                        well.left_top() + vec2(1.0, 0.0),
                        well.right_top() - vec2(1.0, 0.0),
                    ],
                    dark,
                );
            }
        }
        // Brushed metal rail around the slit.
        let rail = slot.expand(self.len(0.35));
        self.gradient(
            rail,
            Color32::from_rgb(0x4a, 0x4c, 0x52),
            Color32::from_rgb(0x2a, 0x2b, 0x30),
        );
        self.painter.line_segment(
            if vertical {
                [
                    rail.left_top() + vec2(rail.width() * 0.35, 1.0),
                    rail.left_bottom() + vec2(rail.width() * 0.35, -1.0),
                ]
            } else {
                [
                    rail.left_top() + vec2(1.0, rail.height() * 0.35),
                    rail.right_top() + vec2(-1.0, rail.height() * 0.35),
                ]
            },
            Stroke::new(hairline, Color32::from_white_alpha(55)),
        );
        self.painter
            .rect_filled(slot, self.radius(0.5), Color32::from_rgb(0x01, 0x01, 0x01));
        // Specular streak down the open slit.
        let streak = if vertical {
            Rect::from_center_size(
                slot.center() - vec2(slot.width() * 0.15, 0.0),
                vec2(slot.width() * 0.35, slot.height() * 0.92),
            )
        } else {
            Rect::from_center_size(
                slot.center() - vec2(0.0, slot.height() * 0.15),
                vec2(slot.width() * 0.92, slot.height() * 0.35),
            )
        };
        self.painter
            .rect_filled(streak, CornerRadius::ZERO, Color32::from_white_alpha(16));
    }

    /// A channel fader travelling from `top` to `bottom` units with printed
    /// rungs; the cap shows where it is (`value` 0–1).
    pub fn fader(&self, x: f32, top: f32, bottom: f32, value: Option<f32>, glow: f32) -> Rect {
        if !self.on_photo() {
            for i in 0..=10 {
                let y = bottom - (bottom - top) * i as f32 / 10.0;
                let half = if i == 0 || i == 10 || i == 5 {
                    12.0
                } else {
                    9.0
                };
                self.line((x - half, y), (x + half, y), hw::LINE);
            }
        }
        self.slot(self.span(x - 0.9, top - 4.0, x + 0.9, bottom + 4.0), true);
        if let Some(v) = value {
            let y = bottom - (bottom - top) * v.clamp(0.0, 1.0);
            let cap = self.rect(x, y, 30.0, 11.0);
            self.occlude_rect(cap, self.radius(2.0));
            self.sprites
                .paint(self.painter, Part::Cap { vertical: false }, cap);
            self.changed_frame(cap, glow);
        }
        self.span(x - 15.0, top - 6.0, x + 15.0, bottom + 6.0)
    }

    /// The crossfader, travelling from `left` to `right` units.
    pub fn crossfader(&self, left: f32, right: f32, y: f32, value: Option<f32>, glow: f32) -> Rect {
        if !self.on_photo() {
            for i in 0..=8 {
                let x = left + (right - left) * i as f32 / 8.0;
                self.line((x, y - 13.0), (x, y + 13.0), hw::LINE);
            }
        }
        self.slot(self.span(left - 4.0, y - 0.9, right + 4.0, y + 0.9), false);
        if let Some(v) = value {
            let x = left + (right - left) * v.clamp(0.0, 1.0);
            let cap = self.rect(x, y, 10.0, 28.0);
            self.occlude_rect(cap, self.radius(2.0));
            self.sprites
                .paint(self.painter, Part::Cap { vertical: true }, cap);
            self.changed_frame(cap, glow);
        }
        self.span(left - 6.0, y - 15.0, right + 6.0, y + 15.0)
    }

    /// A slide switch with `positions` stops, `w` × `h` units, its handle at
    /// `position` (none while unknown).
    pub fn slide_switch(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        positions: usize,
        position: Option<usize>,
        vertical: bool,
        glow: f32,
    ) -> Rect {
        let rect = self.rect(x, y, w, h);
        let slot = if self.on_photo() {
            // Photo already shows the molded switch body; only the trough + handle.
            rect.shrink(self.len(1.6))
        } else {
            let corner = self.radius(1.2);
            self.painter.add(
                RectShape::filled(
                    rect.translate(vec2(0.0, self.len(0.3))),
                    corner,
                    Color32::from_black_alpha(130),
                )
                .with_blur_width(self.len(1.4)),
            );
            self.gradient(
                rect,
                Color32::from_rgb(0x14, 0x14, 0x16),
                Color32::from_rgb(0x0a, 0x0a, 0x0c),
            );
            let hairline = self.len(0.3).max(1.0);
            self.painter.line_segment(
                [
                    rect.left_bottom() + vec2(1.0, 0.0),
                    rect.right_bottom() - vec2(1.0, 0.0),
                ],
                Stroke::new(hairline, Color32::from_white_alpha(32)),
            );
            self.painter.line_segment(
                [
                    rect.left_top() + vec2(1.0, 0.0),
                    rect.right_top() - vec2(1.0, 0.0),
                ],
                Stroke::new(hairline, Color32::from_black_alpha(200)),
            );
            self.painter.line_segment(
                [
                    rect.right_top() + vec2(0.0, 1.0),
                    rect.right_bottom() - vec2(0.0, 1.0),
                ],
                Stroke::new(hairline, Color32::from_white_alpha(22)),
            );
            self.painter.line_segment(
                [
                    rect.left_top() + vec2(0.0, 1.0),
                    rect.left_bottom() - vec2(0.0, 1.0),
                ],
                Stroke::new(hairline, Color32::from_black_alpha(180)),
            );
            let slot = rect.shrink(self.len(1.6));
            self.painter
                .rect_filled(slot, self.radius(0.6), Color32::from_rgb(0x02, 0x02, 0x02));
            self.painter.rect_filled(
                if vertical {
                    Rect::from_center_size(
                        slot.center() - vec2(slot.width() * 0.12, 0.0),
                        vec2(slot.width() * 0.3, slot.height() * 0.9),
                    )
                } else {
                    Rect::from_center_size(
                        slot.center() - vec2(0.0, slot.height() * 0.12),
                        vec2(slot.width() * 0.9, slot.height() * 0.3),
                    )
                },
                CornerRadius::ZERO,
                Color32::from_white_alpha(12),
            );
            slot
        };
        if let Some(p) = position {
            let steps = positions.max(2) - 1;
            let t = p.min(steps) as f32 / steps as f32;
            let handle = if vertical {
                let hh = slot.height() / (positions as f32 * 0.9);
                Rect::from_center_size(
                    Pos2::new(
                        slot.center().x,
                        slot.top() + hh / 2.0 + (slot.height() - hh) * t,
                    ),
                    vec2(slot.width(), hh),
                )
            } else {
                let hw_ = slot.width() / (positions as f32 * 0.9);
                Rect::from_center_size(
                    Pos2::new(
                        slot.left() + hw_ / 2.0 + (slot.width() - hw_) * t,
                        slot.center().y,
                    ),
                    vec2(hw_, slot.height()),
                )
            };
            let handle = handle.expand(self.len(0.5));
            self.occlude_rect(handle, self.radius(1.0));
            self.sprites.paint(
                self.painter,
                Part::Cap {
                    vertical: handle.height() > handle.width(),
                },
                handle,
            );
        }
        self.changed_frame(rect, glow);
        rect
    }

    /// A vertical LED meter of `segments` from `top` to `bottom` units, the
    /// lowest `lit` of them lit (green, then orange, then red at the top),
    /// under a smoked window.
    pub fn meter(
        &self,
        x: f32,
        top: f32,
        bottom: f32,
        w: f32,
        segments: usize,
        lit: usize,
    ) -> Rect {
        let window = self.span(
            x - w / 2.0 - 0.9,
            top - 1.2,
            x + w / 2.0 + 0.9,
            bottom + 1.0,
        );
        let corner = self.radius(0.9);
        self.painter.add(
            RectShape::filled(
                window.translate(vec2(0.0, self.len(0.35))),
                corner,
                Color32::from_black_alpha(150),
            )
            .with_blur_width(self.len(1.8)),
        );
        self.painter
            .rect_filled(window, corner, Color32::from_rgb(0x07, 0x07, 0x08));
        self.painter.line_segment(
            [
                window.left_top() + vec2(1.0, 0.5),
                window.right_top() - vec2(1.0, -0.5),
            ],
            Stroke::new(1.0_f32, Color32::from_white_alpha(26)),
        );
        let pitch = (bottom - top) / segments as f32;
        let chip = self.radius(0.35);
        for i in 0..segments {
            let y1 = bottom - pitch * i as f32;
            // Discrete LED chips with a dark gap between them.
            let seg = self.span(x - w / 2.0, y1 - pitch * 0.62, x + w / 2.0, y1 - pitch * 0.08);
            let color = match segments - i {
                1..=2 => hw::LED_RED,
                3..=4 => hw::LED_ORANGE,
                _ => hw::LED_GREEN,
            };
            if i < lit {
                self.painter.rect_filled(seg, chip, color.gamma_multiply(0.7));
                let core = seg.shrink2(vec2(seg.width() * 0.16, seg.height() * 0.2));
                self.gradient(core, mix(color, Color32::WHITE, 0.58), mix(color, Color32::WHITE, 0.1));
                // Tiny specular along the chip's lit edge.
                let glint = Rect::from_min_max(seg.left_top(), seg.right_top() + vec2(0.0, seg.height() * 0.28));
                self.painter.rect_filled(glint, chip, Color32::from_white_alpha(40));
                self.bloom(seg, self.len(0.3), color, 0.9);
            } else {
                self.painter.rect_filled(seg, chip, mix(color, Color32::from_rgb(0x0a, 0x0a, 0x0b), 0.92));
                self.painter.rect_filled(
                    seg.shrink2(vec2(seg.width() * 0.22, seg.height() * 0.28)),
                    chip,
                    mix(color, Color32::BLACK, 0.72).gamma_multiply(0.22),
                );
            }
        }
        // Smoked glass: cool tint, left reflection, top bezel shade.
        self.painter.rect_filled(
            window,
            corner,
            Color32::from_rgba_premultiplied(0x04, 0x08, 0x0e, 28),
        );
        let sheen = Rect::from_min_max(
            window.left_top(),
            Pos2::new(window.left() + window.width() * 0.38, window.bottom()),
        );
        self.painter
            .rect_filled(sheen, corner, Color32::from_white_alpha(10));
        let shade = Rect::from_min_max(
            window.left_top(),
            window.right_top() + vec2(0.0, self.len(1.6)),
        );
        self.gradient(shade, Color32::from_black_alpha(120), Color32::TRANSPARENT);
        self.span(x - w / 2.0 - 1.0, top, x + w / 2.0 + 1.0, bottom)
    }

    /// A jack socket (decoration).
    pub fn jack(&self, x: f32, y: f32, r: f32) {
        self.sprites.paint(
            self.painter,
            Part::Jack,
            Self::disc(self.pos(x, y), self.len(r)),
        );
    }

    /// A USB socket (decoration): a molded bay, nickel shell and plastic tongue.
    pub fn port(&self, x: f32, y: f32, w: f32, h: f32) {
        let rect = self.rect(x, y, w, h);
        let bay = rect.expand(self.len(1.4));
        let bay_r = self.radius(1.4);
        self.painter.add(
            RectShape::filled(bay.translate(vec2(0.0, self.len(0.45))), bay_r, Color32::from_black_alpha(150)).with_blur_width(self.len(1.6)),
        );
        self.painter.rect_filled(bay, bay_r, hw::WELL);
        self.gradient(bay, Color32::from_rgb(0x14, 0x14, 0x16), Color32::from_rgb(0x09, 0x09, 0x0b));
        let hair = self.len(0.3).max(1.0);
        self.painter.line_segment([bay.left_top() + vec2(1.0, hair), bay.right_top() - vec2(1.0, -hair)], Stroke::new(hair, Color32::from_black_alpha(180)));
        self.painter.line_segment([bay.left_bottom() + vec2(1.0, -hair), bay.right_bottom() - vec2(1.0, hair)], Stroke::new(hair, Color32::from_white_alpha(22)));
        // Nickel shell.
        self.painter.add(
            RectShape::filled(rect.translate(vec2(0.0, self.len(0.25))), self.radius(0.9), Color32::from_black_alpha(140)).with_blur_width(self.len(1.0)),
        );
        self.gradient(rect, Color32::from_rgb(0xb4, 0xb6, 0xbb), Color32::from_rgb(0x4e, 0x50, 0x56));
        self.painter.line_segment(
            [rect.left_top() + vec2(self.len(0.8), hair), rect.right_top() - vec2(self.len(0.8), -hair)],
            Stroke::new(hair, Color32::from_white_alpha(70)),
        );
        self.painter.line_segment(
            [rect.left_bottom() + vec2(self.len(0.8), -hair), rect.right_bottom() - vec2(self.len(0.8), hair)],
            Stroke::new(hair, Color32::from_black_alpha(160)),
        );
        let inside = rect.shrink(self.len(1.05));
        self.painter.rect_filled(inside, self.radius(0.35), Color32::from_rgb(0x02, 0x02, 0x03));
        // Far wall of the shell catches a little light.
        let wall = Rect::from_min_max(inside.left_top(), Pos2::new(inside.right(), inside.top() + inside.height() * 0.22));
        self.painter.rect_filled(wall, self.radius(0.3), Color32::from_white_alpha(18));
        let tongue = Rect::from_min_max(
            inside.left_top() + vec2(inside.width() * 0.18, inside.height() * 0.22),
            Pos2::new(inside.right() - inside.width() * 0.18, inside.center().y + inside.height() * 0.05),
        );
        self.gradient(tongue, Color32::from_rgb(0x2c, 0x2d, 0x32), Color32::from_rgb(0x16, 0x17, 0x1a));
        self.painter.line_segment(
            [tongue.left_top() + vec2(1.0, hair), tongue.right_top() - vec2(1.0, -hair)],
            Stroke::new(hair, Color32::from_white_alpha(28)),
        );
    }

    /// A recessed screen; returns its inside for the caller to draw on. Call
    /// [`Canvas::glass`] after drawing on it.
    pub fn screen(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        let bezel = self.span(x0, y0, x1, y1);
        let corner = self.radius(1.5);
        self.painter.add(
            RectShape::filled(
                bezel.translate(vec2(0.0, self.len(0.6))),
                corner,
                Color32::from_black_alpha(180),
            )
            .with_blur_width(self.len(2.0)),
        );
        self.painter
            .rect_filled(bezel, corner, Color32::from_rgb(0x10, 0x10, 0x12));
        self.gradient(
            bezel.shrink(self.len(0.8)),
            Color32::from_white_alpha(10),
            Color32::TRANSPARENT,
        );
        let hairline = self.len(0.3).max(1.0);
        self.painter.rect_stroke(
            bezel,
            corner,
            Stroke::new(hairline, Color32::from_white_alpha(22)),
            StrokeKind::Inside,
        );
        let inside = bezel.shrink(self.len(2.2));
        self.painter.rect_filled(
            inside.expand(hairline),
            self.radius(0.9),
            Color32::from_rgb(0x02, 0x02, 0x03),
        );
        self.painter
            .rect_filled(inside, self.radius(0.8), hw::SCREEN);
        // The backlight, a little brighter in the middle.
        self.radial(
            inside.center(),
            inside.size() * 0.62,
            Color32::from_rgba_premultiplied(0x0a, 0x10, 0x1a, 0),
            Color32::TRANSPARENT,
        );
        inside
    }

    /// Text lit on a screen, with the faint halo the backlight gives it.
    pub fn screen_text(
        &self,
        at: Pos2,
        align: Align2,
        text: &str,
        font: eframe::egui::FontId,
        color: Color32,
    ) -> Rect {
        let halo = color.gamma_multiply(0.10).additive();
        let d = self.len(0.3).max(0.6);
        for offset in [vec2(-d, 0.0), vec2(d, 0.0), vec2(0.0, -d), vec2(0.0, d)] {
            self.painter
                .text(at + offset, align, text, font.clone(), halo);
        }
        self.painter.text(at, align, text, font, color)
    }

    /// The glass over a screen: the LCD's pixel grid, the room's reflection
    /// from the upper left, and the shadow the bezel casts across its top.
    pub fn glass(&self, inside: Rect) {
        let ctx = self.painter.ctx();
        let tiles = inside.size() * ctx.pixels_per_point() / PIXEL_TILE as f32;
        let uv = Rect::from_min_max(Pos2::ZERO, tiles.to_pos2());
        self.painter.add(
            RectShape::filled(inside, self.radius(0.8), Color32::WHITE)
                .with_texture(self.sprites.pixel_grid(ctx).id(), uv),
        );
        let mut mesh = Mesh::default();
        let reflection = Color32::from_white_alpha(24);
        mesh.colored_vertex(inside.left_top(), reflection);
        mesh.colored_vertex(
            inside.left_top() + vec2(inside.width() * 0.7, 0.0),
            Color32::TRANSPARENT,
        );
        mesh.colored_vertex(
            inside.left_top() + vec2(0.0, inside.height() * 1.0),
            Color32::TRANSPARENT,
        );
        mesh.add_triangle(0, 1, 2);
        self.painter.add(Shape::mesh(mesh));
        let shade = Rect::from_min_max(
            inside.left_top(),
            inside.right_top() + vec2(0.0, self.len(2.0)),
        );
        self.gradient(shade, Color32::from_black_alpha(170), Color32::TRANSPARENT);
    }

    /// A soft elliptical glow from `inner` at `center` to `outer` at `radii`.
    fn radial(&self, center: Pos2, radii: Vec2, inner: Color32, outer: Color32) {
        const STEPS: u32 = 40;
        let mut mesh = Mesh::default();
        mesh.colored_vertex(center, inner);
        for i in 0..STEPS {
            let a = i as f32 / STEPS as f32 * 2.0 * PI;
            mesh.colored_vertex(center + vec2(a.cos() * radii.x, a.sin() * radii.y), outer);
            mesh.add_triangle(0, 1 + i, 1 + (i + 1) % STEPS);
        }
        self.painter.add(Shape::mesh(mesh));
    }

    /// A touch strip (X-PAD): a satin black pad set into the panel. `at` is
    /// where the finger last was (0–1), lit as an LED bar; `glow` brightens it
    /// just after it moves.
    pub fn touch_strip(&self, rect: Rect, at: Option<f32>, glow: f32) {
        if !self.on_photo() {
            let corner = self.radius(2.4);
            let well = rect.expand(self.len(0.9));
            self.painter.add(
                RectShape::filled(
                    well.translate(vec2(0.0, self.len(0.4))),
                    self.radius(3.0),
                    Color32::from_black_alpha(140),
                )
                .with_blur_width(self.len(2.0)),
            );
            self.painter.rect_filled(well, self.radius(3.0), hw::WELL);
            self.gradient(
                rect.shrink(self.len(0.5)),
                Color32::from_rgb(0x22, 0x23, 0x27),
                Color32::from_rgb(0x14, 0x15, 0x17),
            );
            // Soft rubber sheen across the pad.
            let sheen = Rect::from_min_max(
                rect.left_top() + vec2(self.len(2.0), self.len(0.8)),
                Pos2::new(
                    rect.right() - self.len(2.0),
                    rect.top() + rect.height() * 0.45,
                ),
            );
            self.gradient(sheen, Color32::from_white_alpha(16), Color32::TRANSPARENT);
            self.painter.rect_stroke(
                rect,
                corner,
                Stroke::new(self.len(0.35).max(1.0), Color32::from_rgb(0x0a, 0x0a, 0x0b)),
                StrokeKind::Inside,
            );
            let hairline = self.len(0.3).max(1.0);
            self.painter.line_segment(
                [
                    rect.left_bottom() + vec2(self.len(2.0), -hairline),
                    rect.right_bottom() + vec2(-self.len(2.0), -hairline),
                ],
                Stroke::new(hairline, Color32::from_white_alpha(26)),
            );
            self.painter.line_segment(
                [
                    rect.left_top() + vec2(self.len(2.0), hairline),
                    rect.right_top() + vec2(-self.len(2.0), hairline),
                ],
                Stroke::new(hairline, Color32::from_white_alpha(18)),
            );
        }
        if let Some(v) = at {
            let x = rect.left() + rect.width() * v.clamp(0.0, 1.0);
            let bar = Rect::from_center_size(
                Pos2::new(x, rect.center().y),
                vec2(self.len(2.2), rect.height() * 0.72),
            );
            let led = hw::LED_WHITE;
            self.painter.rect_filled(
                bar,
                self.radius(0.6),
                mix(led, hw::WELL, 0.25 - 0.25 * glow),
            );
            self.gradient(
                bar.shrink2(vec2(bar.width() * 0.15, bar.height() * 0.2)),
                mix(led, Color32::WHITE, 0.5),
                led,
            );
            self.bloom(bar, self.len(0.6), led, 0.6 + 0.6 * glow);
        }
    }

    /// A strip of paper tape stuck on the panel (the channel labels), lifting
    /// slightly at its ends.
    pub fn tape(&self, rect: Rect) {
        self.painter.add(
            RectShape::filled(
                rect.translate(vec2(0.0, self.len(0.7))),
                self.radius(0.8),
                Color32::from_black_alpha(150),
            )
            .with_blur_width(self.len(2.2)),
        );
        self.gradient(
            rect,
            Color32::from_rgb(0xf1, 0xef, 0xe8),
            Color32::from_rgb(0xe1, 0xde, 0xd4),
        );
        let ctx = self.painter.ctx();
        let tiles = rect.size() * ctx.pixels_per_point() / GRAIN_TILE as f32;
        let grain = Rect::from_min_max(Pos2::ZERO, tiles.to_pos2());
        self.painter.add(
            RectShape::filled(rect, CornerRadius::ZERO, Color32::WHITE)
                .with_texture(self.sprites.grain(ctx).id(), grain),
        );
        let end = self.len(1.6);
        for (side, x) in [(1.0, rect.left()), (-1.0, rect.right())] {
            let lift = Rect::from_min_max(
                Pos2::new(x.min(x + side * end), rect.top()),
                Pos2::new(x.max(x + side * end), rect.bottom()),
            );
            let (from, to) = if side > 0.0 {
                (Color32::from_black_alpha(26), Color32::TRANSPARENT)
            } else {
                (Color32::TRANSPARENT, Color32::from_black_alpha(26))
            };
            let mut mesh = Mesh::default();
            mesh.colored_vertex(lift.left_top(), from);
            mesh.colored_vertex(lift.right_top(), to);
            mesh.colored_vertex(lift.right_bottom(), to);
            mesh.colored_vertex(lift.left_bottom(), from);
            mesh.add_triangle(0, 1, 2);
            mesh.add_triangle(0, 2, 3);
            self.painter.add(Shape::mesh(mesh));
        }
    }

    /// A hinged plastic flap (over USB B), with a notch to lift it by.
    pub fn cover(&self, rect: Rect) {
        let corner = self.radius(2.5);
        self.painter.add(
            RectShape::filled(rect.translate(vec2(self.len(0.3), self.len(0.9))), corner, Color32::from_black_alpha(170))
                .with_blur_width(self.len(2.4)),
        );
        // Molded plastic body with a soft top sheen.
        self.gradient(rect, Color32::from_rgb(0x22, 0x23, 0x27), Color32::from_rgb(0x14, 0x15, 0x18));
        self.gradient(rect.shrink2(vec2(self.len(1.2), self.len(0.8))), Color32::from_white_alpha(14), Color32::TRANSPARENT);
        let hairline = self.len(0.3).max(1.0);
        self.painter.rect_stroke(rect, corner, Stroke::new(hairline, Color32::from_black_alpha(220)), StrokeKind::Outside);
        // Hinge line along the top edge.
        let inset = self.len(2.0);
        self.painter.line_segment(
            [rect.left_top() + vec2(inset, hairline), rect.right_top() + vec2(-inset, hairline)],
            Stroke::new(hairline, Color32::from_white_alpha(48)),
        );
        self.painter.line_segment(
            [rect.left_top() + vec2(inset, hairline * 2.4), rect.right_top() + vec2(-inset, hairline * 2.4)],
            Stroke::new(hairline, Color32::from_black_alpha(140)),
        );
        // Side bevels.
        self.painter.line_segment(
            [rect.left_top() + vec2(hairline, inset), rect.left_bottom() + vec2(hairline, -inset)],
            Stroke::new(hairline, Color32::from_white_alpha(22)),
        );
        self.painter.line_segment(
            [rect.right_top() + vec2(-hairline, inset), rect.right_bottom() - vec2(hairline, inset)],
            Stroke::new(hairline, Color32::from_black_alpha(120)),
        );
        let notch = Rect::from_center_size(rect.center_bottom() - vec2(0.0, self.len(2.6)), vec2(self.len(9.0), self.len(2.2)));
        self.painter.rect_filled(notch, self.radius(1.1), Color32::from_rgb(0x0a, 0x0a, 0x0b));
        self.painter.line_segment(
            [notch.left_top() + vec2(self.len(1.0), hairline), notch.right_top() - vec2(self.len(1.0), -hairline)],
            Stroke::new(hairline, Color32::from_black_alpha(180)),
        );
        self.painter.line_segment(
            [notch.left_bottom() + vec2(self.len(1.0), 0.0), notch.right_bottom() - vec2(self.len(1.0), 0.0)],
            Stroke::new(hairline, Color32::from_white_alpha(28)),
        );
    }

    /// A rounded outline around a group of controls, as silk-printed on the panel.
    pub fn frame(&self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let rect = self.span(x0, y0, x1, y1);
        let corner = self.radius(2.0);
        let width = self.len(0.4).max(1.0);
        let d = (self.len(0.2)).max(0.45);
        self.painter.rect_stroke(rect.translate(vec2(d * 0.35, d * 0.5)), corner, Stroke::new(width, Color32::from_black_alpha(75)), StrokeKind::Middle);
        self.painter.rect_stroke(rect.translate(vec2(-d * 0.25, -d * 0.35)), corner, Stroke::new(width * 0.65, Color32::from_white_alpha(14)), StrokeKind::Middle);
        self.painter.rect_stroke(rect, corner, Stroke::new(width, hw::LINE), StrokeKind::Middle);
    }

    /// The whole panel: the mixer's shadow on its surroundings, the chassis'
    /// rim, the powder-coated plate with the room's light falling across it,
    /// and screws in its corners.
    pub fn plate(&self, rect: Rect) {
        self.photo.set(false);
        let ctx = self.painter.ctx();
        self.chassis_under(rect);
        let corner = self.radius(4.0);
        self.painter.rect_filled(rect, corner, hw::PANEL);
        let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        self.painter.add(
            RectShape::filled(rect, corner, Color32::WHITE)
                .with_texture(self.sprites.lighting(ctx).id(), full),
        );
        let tiles = rect.size() * ctx.pixels_per_point() / GRAIN_TILE as f32;
        let grain = Rect::from_min_max(Pos2::ZERO, tiles.to_pos2());
        self.painter.add(
            RectShape::filled(rect, corner, Color32::WHITE)
                .with_texture(self.sprites.grain(ctx).id(), grain),
        );
        self.chassis_over(rect);
    }

    /// Product-photo faceplate under live controls: chassis chrome around
    /// `texture`, with no synthetic powder coat or grain (the photo carries
    /// those). Call this *instead of* [`Self::plate`] — not after it.
    ///
    /// UV is the full texture (`0..1`). Crop the PNG (or pass a pre-cropped
    /// handle) so landmarks line up with panel units.
    pub fn faceplate(&self, rect: Rect, texture: &TextureHandle) {
        // Subsequent wells/silk punch through so the photo recesses show.
        self.photo.set(true);
        self.chassis_under(rect);
        let corner = self.radius(4.0);
        let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        self.painter.add(
            RectShape::filled(rect, corner, Color32::WHITE)
                .with_texture(texture.id(), full),
        );
        self.chassis_over(rect);
    }

    /// Drop shadow and metal rim under the plate surface.
    fn chassis_under(&self, rect: Rect) {
        self.painter.add(
            RectShape::filled(
                rect.translate(vec2(0.0, self.len(4.0))),
                self.radius(6.0),
                Color32::from_black_alpha(175),
            )
            .with_blur_width(self.len(22.0)),
        );
        let rim = rect.expand(self.len(2.4));
        self.gradient(
            rim,
            Color32::from_rgb(0x12, 0x12, 0x14),
            Color32::from_rgb(0x07, 0x07, 0x08),
        );
        self.painter.rect_stroke(
            rim,
            self.radius(5.5),
            Stroke::new(self.len(0.4).max(1.0), Color32::from_rgb(0x34, 0x35, 0x3a)),
            StrokeKind::Inside,
        );
        self.painter.line_segment(
            [
                rim.left_top() + vec2(self.len(6.0), 1.0),
                rim.right_top() - vec2(self.len(6.0), -1.0),
            ],
            Stroke::new(1.0_f32, Color32::from_white_alpha(28)),
        );
    }

    /// Inner lip, edge lights, and corner screws over the plate surface.
    fn chassis_over(&self, rect: Rect) {
        let lip = rect.shrink(self.len(0.6));
        self.painter.rect_stroke(
            lip,
            self.radius(3.6),
            Stroke::new(self.len(0.35).max(0.8), Color32::from_black_alpha(90)),
            StrokeKind::Inside,
        );
        let hairline = self.len(0.35).max(1.0);
        let inset = self.len(4.0);
        self.painter.line_segment(
            [
                rect.left_top() + vec2(inset, hairline / 2.0),
                rect.right_top() + vec2(-inset, hairline / 2.0),
            ],
            Stroke::new(hairline, Color32::from_white_alpha(40)),
        );
        self.painter.line_segment(
            [
                rect.left_top() + vec2(hairline / 2.0, inset),
                rect.left_bottom() + vec2(hairline / 2.0, -inset),
            ],
            Stroke::new(hairline, Color32::from_white_alpha(22)),
        );
        self.painter.line_segment(
            [
                rect.left_bottom() + vec2(inset, -hairline / 2.0),
                rect.right_bottom() + vec2(-inset, -hairline / 2.0),
            ],
            Stroke::new(hairline, Color32::from_black_alpha(170)),
        );
        self.painter.line_segment(
            [
                rect.right_top() + vec2(-hairline / 2.0, inset),
                rect.right_bottom() - vec2(hairline / 2.0, inset),
            ],
            Stroke::new(hairline, Color32::from_black_alpha(110)),
        );
        let s = self.len(5.5);
        for at in [
            rect.left_top() + vec2(s, s),
            rect.right_top() + vec2(-s, s),
            rect.left_bottom() + vec2(s, -s),
            rect.right_bottom() + vec2(-s, -s),
        ] {
            self.sprites
                .paint(self.painter, Part::Screw, Self::disc(at, self.len(2.4)));
        }
    }

    /// A horizontal bar on a screen, filled to `value` (0–1).
    pub fn screen_bar(&self, rect: Rect, value: Option<f32>, color: Color32) {
        self.painter
            .rect_filled(rect, CornerRadius::ZERO, color.gamma_multiply(0.18));
        if let Some(v) = value {
            let mut fill = rect;
            fill.set_width(rect.width() * v.clamp(0.0, 1.0));
            self.painter.rect_filled(fill, CornerRadius::ZERO, color);
        }
    }

    /// Draw a printed line through `points` (curve icons on the fader curve
    /// switches), with the same silk emboss as [`Canvas::line`].
    pub fn polyline(&self, points: &[(f32, f32)], color: Color32) {
        let pts: Vec<Pos2> = points.iter().map(|(x, y)| self.pos(*x, *y)).collect();
        let width = self.len(0.45).max(1.0);
        let d = (self.len(0.18)).max(0.4);
        let offset = |pts: &[Pos2], o: Vec2| pts.iter().map(|p| *p + o).collect::<Vec<_>>();
        self.painter.add(Shape::line(offset(&pts, vec2(d * 0.4, d * 0.55)), Stroke::new(width, Color32::from_black_alpha(70))));
        self.painter.add(Shape::line(offset(&pts, vec2(-d * 0.3, -d * 0.4)), Stroke::new(width * 0.7, Color32::from_white_alpha(16))));
        self.painter.add(Shape::line(pts, Stroke::new(width, color)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_way_switches_read_their_sent_values() {
        assert_eq!(three_way_position(0), 0);
        assert_eq!(three_way_position(64), 1);
        assert_eq!(three_way_position(127), 2);
    }

    #[test]
    fn glow_fades_out() {
        let now = Instant::now();
        assert_eq!(glow(None, now), 0.0);
        assert!((glow(Some(now), now) - 1.0).abs() < 1e-6);
        assert_eq!(glow(Some(now), now + GLOW * 2), 0.0);
    }

    #[test]
    fn selector_positions_spread_evenly_and_symmetrically() {
        let a = spread_angles(14, SWEEP);
        assert_eq!(a.len(), 14);
        assert!((a[0] + SWEEP).abs() < 1e-6 && (a[13] - SWEEP).abs() < 1e-6);
        assert!((a[6] + a[7]).abs() < 1e-6);
        assert_eq!(spread_angles(1, SWEEP), vec![0.0]);
    }

    #[test]
    fn mixing_moves_between_colors() {
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 0.0), Color32::BLACK);
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 1.0), Color32::WHITE);
        assert_eq!(
            mix(Color32::from_gray(100), Color32::from_gray(200), 0.5),
            Color32::from_gray(150)
        );
    }
}
