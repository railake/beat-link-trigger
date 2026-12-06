//! Small shapes the collection page draws itself rather than relying on font
//! glyphs: rating stars, sort arrows, disclosure triangles and color swatches.

use super::super::theme::{pal, R_SMALL};
use crate::rekordbox::model::COLOR_RGB;
use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, Painter, Pos2, Rect, Sense, Shape, Stroke, Ui,
};

/// The color rekordbox shows for a track color (1 = pink … 8 = purple).
pub fn track_color(color: u8) -> Option<Color32> {
    let [r, g, b] = *COLOR_RGB.get(usize::from(color).checked_sub(1)?)?;
    Some(Color32::from_rgb(r, g, b))
}

/// The gold of rating stars.
pub const STAR: Color32 = Color32::from_rgb(0xf2, 0xc7, 0x18);

fn star_points(center: Pos2, radius: f32) -> ([Pos2; 5], [Pos2; 5]) {
    let at = |i: usize, r: f32, offset: f32| {
        let angle = (-90.0 + offset + 72.0 * i as f32).to_radians();
        center + vec2(angle.cos(), angle.sin()) * r
    };
    let outer = std::array::from_fn(|i| at(i, radius, 0.0));
    let inner = std::array::from_fn(|i| at(i, radius * 0.45, 36.0));
    (outer, inner)
}

/// A five-pointed star, filled or outlined.
pub fn star(painter: &Painter, center: Pos2, radius: f32, filled: bool, color: Color32) {
    let (outer, inner) = star_points(center, radius);
    if filled {
        // A star is not convex: fill it as a pentagon plus five points.
        painter.add(Shape::convex_polygon(inner.to_vec(), color, Stroke::NONE));
        for i in 0..5 {
            painter.add(Shape::convex_polygon(
                vec![inner[(i + 4) % 5], outer[i], inner[i]],
                color,
                Stroke::NONE,
            ));
        }
    } else {
        let outline = (0..5).flat_map(|i| [outer[i], inner[i]]).collect();
        painter.add(Shape::closed_line(outline, Stroke::new(1.0_f32, color)));
    }
}

/// Paint a 0–5 star rating starting at `left`, centered vertically on it.
pub fn stars(painter: &Painter, left: Pos2, rating: u8, size: f32) {
    for i in 0..5u8 {
        let center = left + vec2(size * (i as f32 + 0.5), 0.0);
        let lit = i < rating;
        star(
            painter,
            center,
            size * 0.42,
            lit,
            if lit {
                STAR
            } else {
                pal::TEXT_FAINT.get().gamma_multiply(0.6)
            },
        );
    }
}

/// A row of stars to click: clicking star n sets the rating to n, and clicking the
/// current rating clears it. Returns true if it changed.
pub fn star_picker(ui: &mut Ui, rating: &mut u8, size: f32) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(size * 5.0, size), Sense::click());
    let hovered = response
        .hover_pos()
        .map(|p| (((p.x - rect.left()) / size).floor() as u8 + 1).min(5));
    let shown = hovered.unwrap_or(*rating);
    stars(ui.painter(), rect.left_center(), shown, size);
    let mut changed = false;
    if let (true, Some(n)) = (response.clicked(), hovered) {
        *rating = if *rating == n { 0 } else { n };
        changed = true;
    }
    response.on_hover_text("At least this many stars; click the same star again to clear");
    changed
}

/// A small filled triangle pointing up (ascending) or down.
pub fn sort_arrow(painter: &Painter, center: Pos2, ascending: bool, color: Color32) {
    let (w, h) = (3.5, 3.0);
    let points = if ascending {
        vec![
            center + vec2(0.0, -h),
            center + vec2(w, h),
            center + vec2(-w, h),
        ]
    } else {
        vec![
            center + vec2(-w, -h),
            center + vec2(w, -h),
            center + vec2(0.0, h),
        ]
    };
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

/// A disclosure triangle, pointing right when closed and down when open.
pub fn disclosure(painter: &Painter, center: Pos2, open: bool, color: Color32) {
    let s = 3.5;
    let points = if open {
        vec![
            center + vec2(-s, -s * 0.6),
            center + vec2(s, -s * 0.6),
            center + vec2(0.0, s * 0.8),
        ]
    } else {
        vec![
            center + vec2(-s * 0.6, -s),
            center + vec2(s * 0.8, 0.0),
            center + vec2(-s * 0.6, s),
        ]
    };
    painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
}

/// A track color swatch.
pub fn swatch(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    painter.rect_filled(
        Rect::from_center_size(center, vec2(size, size)),
        CornerRadius::same(R_SMALL / 2),
        color,
    );
}

/// Lay out text on one line, cut short with an ellipsis to fit `width`.
pub fn elided(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width.max(8.0));
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.fonts(|f| f.layout_job(job))
}

/// Where a galley sits when vertically centered at `x` in `rect`.
pub fn left_center(rect: Rect, x: f32, galley: &egui::Galley) -> Pos2 {
    pos2(x, rect.center().y - galley.size().y / 2.0)
}
