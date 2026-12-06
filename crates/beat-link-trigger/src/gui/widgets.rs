//! Small custom controls shared by every page: segmented switchers, LEDs, pills,
//! toggle switches, cards and empty states, drawn in the djay-style theme.

use super::theme::{self, pal, R_LARGE, R_MED, R_SMALL};
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, Frame, Margin, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, Ui, Vec2, WidgetText,
};

/// A card: the raised surface used for decks, inspectors and settings groups.
pub fn card() -> Frame {
    Frame::new()
        .fill(pal::BG_CARD.get())
        .corner_radius(CornerRadius::same(R_LARGE))
        .inner_margin(Margin::same(14))
        .stroke(Stroke::new(1.0_f32, pal::SEPARATOR))
}

/// A small, uppercase group label (as in djay's library source list).
pub fn caption(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .size(10.5)
            .color(pal::TEXT_FAINT)
            .extra_letter_spacing(0.9),
    );
}

/// A page heading with an explanatory subtitle.
pub fn page_title(ui: &mut Ui, title: &str, subtitle: &str) {
    ui.label(RichText::new(title).size(22.0).color(pal::TEXT));
    if !subtitle.is_empty() {
        ui.label(RichText::new(subtitle).color(pal::TEXT_DIM));
    }
}

/// Dim helper text.
pub fn hint(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.label(RichText::new(text.into()).size(11.5).color(pal::TEXT_FAINT))
}

/// How lit an LED is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Led {
    /// Dark: disabled.
    Off,
    /// A colored ring: enabled and waiting.
    Armed,
    /// Glowing: active.
    Lit,
}

/// Paint an LED in an existing rect.
pub fn paint_led(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    color: Color32,
    state: Led,
) {
    match state {
        Led::Off => {
            painter.circle_filled(center, radius, pal::LED_OFF);
        }
        Led::Armed => {
            painter.circle_filled(center, radius, pal::LED_OFF);
            painter.circle_stroke(
                center,
                radius - 0.75,
                Stroke::new(1.5_f32, color.gamma_multiply(0.85)),
            );
        }
        Led::Lit => {
            painter.circle_filled(center, radius * 2.4, color.gamma_multiply(0.10));
            painter.circle_filled(center, radius * 1.6, color.gamma_multiply(0.22));
            painter.circle_filled(center, radius, color);
            painter.circle_filled(
                center + vec2(-radius * 0.3, -radius * 0.3),
                radius * 0.35,
                Color32::from_white_alpha(120),
            );
        }
    }
}

/// An LED widget.
pub fn led(ui: &mut Ui, color: Color32, state: Led, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_led(ui.painter(), rect.center(), size * 0.3, color, state);
    response
}

/// A rounded label used for states (MASTER, SYNC, ON AIR) and counts.
pub fn pill(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), theme::display_font(10.5), fg);
    let size = vec2(galley.size().x + 12.0, 18.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(9), bg);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, fg);
    response
}

/// A state pill that is bright when `on` and a dim outline when off. Clickable.
pub fn state_pill(
    ui: &mut Ui,
    text: &str,
    color: Color32,
    on: bool,
    interactive: bool,
) -> Response {
    let fg = if on {
        Color32::BLACK
    } else {
        pal::TEXT_FAINT.get()
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), theme::display_font(10.5), fg);
    let size = vec2(galley.size().x + 14.0, 20.0);
    let sense = if interactive {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let painter = ui.painter();
    if on {
        painter.rect_filled(rect, CornerRadius::same(R_SMALL), color);
    } else {
        let stroke = if interactive && response.hovered() {
            color.gamma_multiply(0.8)
        } else {
            pal::BG_CONTROL_ACTIVE.get()
        };
        painter.rect_stroke(
            rect,
            CornerRadius::same(R_SMALL),
            Stroke::new(1.0_f32, stroke),
            StrokeKind::Inside,
        );
    }
    painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
    response
}

/// One option of a [`segmented`] control.
pub struct Segment<'a, T> {
    pub value: T,
    pub label: &'a str,
    /// The fill when selected (defaults to the neutral raised gray).
    pub color: Option<Color32>,
    pub tooltip: Option<&'a str>,
}

impl<'a, T> Segment<'a, T> {
    pub fn new(value: T, label: &'a str) -> Self {
        Segment {
            value,
            label,
            color: None,
            tooltip: None,
        }
    }
    pub fn color(mut self, color: Color32) -> Self {
        self.color = Some(color);
        self
    }
    pub fn tooltip(mut self, tooltip: &'a str) -> Self {
        self.tooltip = Some(tooltip);
        self
    }
}

/// A djay-style segmented control (like its mode switcher). Returns true when the
/// selection changed.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    value: &mut T,
    segments: &[Segment<'_, T>],
) -> bool {
    segmented_sized(ui, id, value, segments, 24.0)
}

pub fn segmented_sized<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    value: &mut T,
    segments: &[Segment<'_, T>],
    height: f32,
) -> bool {
    let id = ui.make_persistent_id(id);
    let font = theme::display_font(12.0);
    let galleys: Vec<_> = segments
        .iter()
        .map(|s| {
            ui.painter()
                .layout_no_wrap(s.label.to_string(), font.clone(), pal::TEXT.get())
        })
        .collect();
    let widths: Vec<f32> = galleys
        .iter()
        .map(|g| (g.size().x + 20.0).max(height + 6.0))
        .collect();
    let total = widths.iter().sum::<f32>() + 4.0;
    let (rect, _) = ui.allocate_exact_size(vec2(total, height), Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(R_MED + 1), pal::BG_FIELD);
    painter.rect_stroke(
        rect,
        CornerRadius::same(R_MED + 1),
        Stroke::new(1.0_f32, pal::SEPARATOR),
        StrokeKind::Inside,
    );
    let mut x = rect.left() + 2.0;
    let mut changed = false;
    for (i, (segment, galley)) in segments.iter().zip(galleys).enumerate() {
        let seg_rect =
            Rect::from_min_size(pos2(x, rect.top() + 2.0), vec2(widths[i], height - 4.0));
        x += widths[i];
        let mut response = ui.interact(seg_rect, id.with(i), Sense::click());
        if let Some(tip) = segment.tooltip {
            response = response.on_hover_text(tip);
        }
        let selected = *value == segment.value;
        if response.clicked() && !selected {
            *value = segment.value;
            changed = true;
        }
        let fill = if selected {
            segment.color.unwrap_or(pal::BG_CONTROL_ACTIVE.get())
        } else if response.hovered() {
            pal::BG_CONTROL.get()
        } else {
            Color32::TRANSPARENT
        };
        painter.rect_filled(seg_rect, CornerRadius::same(R_MED), fill);
        let text_color = match (selected, segment.color) {
            (true, Some(c)) if is_light(c) => Color32::BLACK,
            (true, _) => pal::TEXT.get(),
            (false, Some(c)) if response.hovered() => c,
            (false, _) => pal::TEXT_DIM.get(),
        };
        painter.galley(seg_rect.center() - galley.size() / 2.0, galley, text_color);
    }
    changed
}

/// Whether text on this color should be dark.
pub fn is_light(c: Color32) -> bool {
    let [r, g, b, _] = c.to_array();
    (0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)) > 150.0
}

/// An iOS/macOS style toggle switch.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let size = vec2(34.0, 20.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(response.id, *on);
    let painter = ui.painter();
    let track = lerp_color(pal::BG_CONTROL_ACTIVE.get(), pal::ACCENT.get(), t);
    painter.rect_filled(rect, CornerRadius::same(10), track);
    let knob_x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
    painter.circle_filled(
        pos2(knob_x, rect.center().y + 0.5),
        8.5,
        Color32::from_black_alpha(60),
    );
    painter.circle_filled(pos2(knob_x, rect.center().y), 8.0, Color32::WHITE);
    response
}

/// A labelled toggle switch with optional explanation underneath.
pub fn toggle_row(ui: &mut Ui, label: &str, help: &str, on: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        changed = toggle(ui, on).changed();
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(RichText::new(label).color(pal::TEXT));
            if !help.is_empty() {
                hint(ui, help);
            }
        });
    });
    changed
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let l = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(ar, br), l(ag, bg), l(ab, bb), l(aa, ba))
}

/// The prominent button for the main action of a page or card.
pub fn primary_button(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(
        egui::Button::new(RichText::new(text.into()).color(Color32::WHITE))
            .fill(pal::ACCENT)
            .corner_radius(CornerRadius::same(R_MED))
            .min_size(vec2(0.0, 26.0)),
    )
}

/// A button for destructive actions.
pub fn danger_button(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(egui::Button::new(RichText::new(text.into()).color(pal::ERR)).min_size(vec2(0.0, 26.0)))
}

/// A frameless icon button with a hover highlight.
pub fn icon_button(ui: &mut Ui, icon: &str, tooltip: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(icon).size(14.0).color(pal::TEXT_DIM))
            .frame(false)
            .min_size(vec2(24.0, 24.0)),
    )
    .on_hover_text(tooltip)
}

/// A deck number tile in the deck's color.
pub fn deck_tile(ui: &mut Ui, number: u8, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_deck_tile(ui.painter(), rect, number, true);
    response
}

pub fn paint_deck_tile(painter: &egui::Painter, rect: Rect, number: u8, lit: bool) {
    let color = theme::deck_color(number);
    let (fill, fg) = if lit {
        (
            color,
            if is_light(color) {
                Color32::BLACK
            } else {
                Color32::WHITE
            },
        )
    } else {
        (pal::BG_CONTROL.get(), color)
    };
    painter.rect_filled(rect, CornerRadius::same(R_SMALL), fill);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        number.to_string(),
        theme::display_font(rect.height() * 0.62),
        fg,
    );
}

/// A centered placeholder for empty pages, with room for call-to-action buttons.
pub fn empty_state(
    ui: &mut Ui,
    icon: &str,
    title: &str,
    body: &str,
    actions: impl FnOnce(&mut Ui),
) {
    let height = ui.available_height();
    ui.vertical_centered(|ui| {
        ui.add_space((height * 0.22).clamp(12.0, 140.0));
        ui.label(RichText::new(icon).size(34.0).color(pal::TEXT_FAINT));
        ui.add_space(6.0);
        ui.label(RichText::new(title).size(17.0).color(pal::TEXT));
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(body).color(pal::TEXT_DIM)).wrap());
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            // Center the row of actions.
            let width = 320.0_f32.min(ui.available_width());
            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
            ui.allocate_ui(vec2(width, 30.0), |ui| ui.horizontal_centered(actions));
        });
    });
}

/// A two-column form: dim labels on the left, controls on the right.
pub fn form(ui: &mut Ui, id: impl std::hash::Hash, rows: impl FnOnce(&mut FormRows<'_>)) {
    egui::Grid::new(id)
        .num_columns(2)
        .spacing(vec2(14.0, 10.0))
        .min_col_width(96.0)
        .show(ui, |ui| {
            let mut f = FormRows { ui };
            rows(&mut f);
        });
}

pub struct FormRows<'a> {
    ui: &'a mut Ui,
}

impl FormRows<'_> {
    pub fn row<R>(&mut self, label: &str, control: impl FnOnce(&mut Ui) -> R) -> R {
        self.ui.label(RichText::new(label).color(pal::TEXT_DIM));
        let r = self.ui.horizontal_wrapped(control).inner;
        self.ui.end_row();
        r
    }
}

/// A key/value line for read-only details.
pub fn detail(ui: &mut Ui, key: &str, value: impl Into<WidgetText>) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [96.0, 16.0],
            egui::Label::new(RichText::new(key).color(pal::TEXT_FAINT)),
        );
        ui.label(value);
    });
}

/// A dim label and its value on one line, for metadata rows.
pub fn detail_inline(ui: &mut Ui, key: &str, value: impl Into<String>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new(key).size(11.0).color(pal::TEXT_FAINT));
        ui.label(RichText::new(value.into()).color(pal::TEXT));
    });
}

/// A titled settings group: djay's popover sections (caption, then content on a
/// slightly raised surface).
pub fn group<R>(ui: &mut Ui, title: &str, content: impl FnOnce(&mut Ui) -> R) -> R {
    ui.add_space(6.0);
    caption(ui, title);
    ui.add_space(2.0);
    Frame::new()
        .fill(pal::BG_CARD.get())
        .corner_radius(CornerRadius::same(R_LARGE))
        .inner_margin(Margin::same(14))
        .stroke(Stroke::new(1.0_f32, pal::SEPARATOR_STRONG))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui)
        })
        .inner
}

/// Paint a play (triangle) or pause (bars) glyph.
pub fn paint_transport_glyph(painter: &egui::Painter, rect: Rect, playing: bool, color: Color32) {
    let c = rect.center();
    let s = rect.height() * 0.22;
    if playing {
        let w = s * 0.55;
        for dx in [-s * 0.55, s * 0.55] {
            painter.rect_filled(
                Rect::from_center_size(c + vec2(dx, 0.0), vec2(w, s * 2.0)),
                CornerRadius::same(1),
                color,
            );
        }
    } else {
        let pts = vec![
            c + vec2(-s * 0.75, -s),
            c + vec2(s * 1.1, 0.0),
            c + vec2(-s * 0.75, s),
        ];
        painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
    }
}

/// The round play/pause button of a deck.
pub fn play_button(ui: &mut Ui, playing: bool, color: Color32, size: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let painter = ui.painter();
    let ring = if playing {
        pal::PLAY
    } else if response.hovered() {
        color
    } else {
        pal::BG_CONTROL_ACTIVE.get()
    };
    painter.circle_filled(rect.center(), size / 2.0, pal::BG_CONTROL);
    painter.circle_stroke(rect.center(), size / 2.0 - 1.0, Stroke::new(2.0_f32, ring));
    paint_transport_glyph(
        painter,
        rect,
        playing,
        if playing { pal::PLAY } else { pal::TEXT.get() },
    );
    response.on_hover_text(if playing { "Pause" } else { "Play" })
}

/// A group of frameless buttons on one rounded control surface, like the
/// button clusters in djay's toolbar.
pub fn pill_group<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let frame = Frame::new()
        .fill(pal::CHROME_CONTROL.get())
        .stroke(Stroke::new(1.0_f32, pal::CHROME_EDGE))
        .corner_radius(CornerRadius::same(theme::R_PILL))
        .inner_margin(Margin::symmetric(4, 0));
    frame
        .show(ui, |ui| {
            // Framed buttons keep their padding; make the frame invisible until hovered.
            let w = &mut ui.visuals_mut().widgets;
            for state in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
                state.bg_stroke = Stroke::NONE;
                state.corner_radius = CornerRadius::same(10);
            }
            w.inactive.weak_bg_fill = Color32::TRANSPARENT;
            // Washes over the group's own, like it, so the glass still shows.
            w.hovered.weak_bg_fill = pal::CHROME_CONTROL.get();
            w.open.weak_bg_fill = pal::CHROME_CONTROL_HOVER.get();
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.spacing_mut().button_padding = vec2(10.0, 2.0);
            ui.set_height(22.0);
            add_contents(ui)
        })
        .inner
}
