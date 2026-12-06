//! Line icons drawn with the painter, so they look the same on every system
//! (several emoji and symbols are missing from the system fonts) and match the
//! thin, rounded style of djay's source list.

use eframe::egui::{
    vec2, Color32, CornerRadius, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind,
    Ui,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Bolt,
    Function,
    Show,
    Link,
    Overlay,
    Playlist,
    Remote,
    Archive,
    Midi,
    Logs,
    Record,
    Plus,
    Close,
    Trash,
    More,
    Copy,
    /// A record: the rekordbox collection.
    Collection,
    Folder,
    /// A My Tag label.
    Tag,
    /// A clock: rekordbox histories.
    Clock,
    /// Sampler pads.
    Grid,
    /// A cue marker: hot cue bank lists.
    Cue,
    /// Two knobs over a crossfader: the DJM mixer.
    Mixer,
    /// An SD card.
    SdCard,
    /// A player seen from above (jog wheel and screen): the players' media.
    Player,
    /// A cog: Settings, and their General pane.
    Gear,
    /// A hub wired to two devices: the Pro DJ Link network.
    Network,
    /// A magnifying glass, for search fields.
    Search,
    /// Back and forward.
    ChevronLeft,
    ChevronRight,
}

/// Paint an icon centered in `rect` (designed on a 16-point grid).
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = rect.width().min(rect.height()) / 16.0;
    let o = rect.center() - vec2(8.0 * s, 8.0 * s);
    let p = |x: f32, y: f32| -> Pos2 { o + vec2(x * s, y * s) };
    let line = Stroke::new(1.4_f32 * s.max(0.8), color);
    let seg = |a: Pos2, b: Pos2| painter.line_segment([a, b], line);
    match icon {
        Icon::Bolt => {
            let pts = vec![
                p(9.5, 1.5),
                p(3.5, 9.0),
                p(7.5, 9.0),
                p(6.5, 14.5),
                p(12.5, 7.0),
                p(8.5, 7.0),
            ];
            painter.add(Shape::closed_line(pts, line));
        }
        Icon::Function => {
            // An italic f with a crossbar.
            painter.add(Shape::line(
                vec![
                    p(12.0, 3.0),
                    p(10.5, 2.0),
                    p(8.8, 2.6),
                    p(7.6, 6.0),
                    p(6.0, 13.0),
                    p(4.5, 14.2),
                    p(3.2, 13.6),
                ],
                line,
            ));
            seg(p(5.0, 6.5), p(11.0, 6.5));
        }
        Icon::Show => {
            // Two beamed notes.
            painter.circle_filled(p(4.5, 12.5), 2.0 * s, color);
            painter.circle_filled(p(11.5, 11.0), 2.0 * s, color);
            seg(p(6.3, 12.3), p(6.3, 3.5));
            seg(p(13.3, 10.8), p(13.3, 2.0));
            painter.add(Shape::convex_polygon(
                vec![p(6.3, 3.5), p(13.3, 2.0), p(13.3, 4.2), p(6.3, 5.7)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Link => {
            // Two interlocking rings.
            painter.circle_stroke(p(5.8, 8.0), 3.8 * s, line);
            painter.circle_stroke(p(10.2, 8.0), 3.8 * s, line);
        }
        Icon::Overlay => {
            let screen = Rect::from_min_max(p(1.5, 3.0), p(14.5, 11.5));
            painter.rect_stroke(screen, CornerRadius::same(2), line, StrokeKind::Middle);
            seg(p(5.5, 14.0), p(10.5, 14.0));
            seg(p(8.0, 11.5), p(8.0, 14.0));
            painter.circle_filled(p(5.0, 7.2), 1.4 * s, color);
        }
        Icon::Playlist => {
            for (i, y) in [4.0, 8.0, 12.0].iter().enumerate() {
                painter.circle_filled(p(3.0, *y), 1.0 * s, color);
                seg(p(5.5, *y), p(if i == 2 { 10.0 } else { 14.0 }, *y));
            }
        }
        Icon::Remote => {
            // Three faders.
            for (x, knob) in [(4.0, 10.0), (8.0, 5.0), (12.0, 8.5)] {
                seg(p(x, 2.0), p(x, 14.0));
                painter.rect_filled(
                    Rect::from_center_size(p(x, knob), vec2(4.0 * s, 2.4 * s)),
                    CornerRadius::same(1),
                    color,
                );
            }
        }
        Icon::Archive => {
            // A USB stick.
            let body = Rect::from_min_max(p(4.0, 6.0), p(12.0, 15.0));
            painter.rect_stroke(body, CornerRadius::same(2), line, StrokeKind::Middle);
            painter.rect_stroke(
                Rect::from_min_max(p(5.5, 1.5), p(10.5, 6.0)),
                CornerRadius::ZERO,
                line,
                StrokeKind::Middle,
            );
            painter.rect_filled(
                Rect::from_min_max(p(6.6, 2.8), p(7.6, 3.8)),
                CornerRadius::ZERO,
                color,
            );
            painter.rect_filled(
                Rect::from_min_max(p(8.4, 2.8), p(9.4, 3.8)),
                CornerRadius::ZERO,
                color,
            );
        }
        Icon::SdCard => {
            // A card with one corner cut off, and its contacts.
            painter.add(Shape::closed_line(
                vec![
                    p(3.5, 1.5),
                    p(10.0, 1.5),
                    p(12.5, 4.0),
                    p(12.5, 14.5),
                    p(3.5, 14.5),
                ],
                line,
            ));
            for x in [5.6, 7.6, 9.6] {
                seg(p(x, 3.5), p(x, 6.0));
            }
        }
        Icon::Player => {
            // A player's top panel: a screen above a jog wheel.
            let body = Rect::from_min_max(p(2.0, 1.5), p(14.0, 14.5));
            painter.rect_stroke(body, CornerRadius::same(2), line, StrokeKind::Middle);
            seg(p(5.0, 4.0), p(11.0, 4.0));
            painter.circle_stroke(p(8.0, 9.6), 3.2 * s, line);
            painter.circle_filled(p(8.0, 9.6), 0.8 * s, color);
        }
        Icon::Mixer => {
            // Two knobs over a crossfader.
            for (cx, ax, ay) in [(4.5, 2.6, 3.4), (11.5, 13.2, 3.6)] {
                painter.circle_stroke(p(cx, 5.0), 3.0 * s, line);
                seg(p(cx, 5.0), p(ax, ay));
            }
            seg(p(2.0, 12.5), p(14.0, 12.5));
            painter.rect_filled(
                Rect::from_center_size(p(9.5, 12.5), vec2(2.4 * s, 4.4 * s)),
                CornerRadius::same(1),
                color,
            );
        }
        Icon::Midi => {
            // A MIDI DIN socket.
            painter.circle_stroke(p(8.0, 8.0), 6.5 * s, line);
            for (x, y) in [(4.8, 8.6), (11.2, 8.6), (5.8, 5.4), (10.2, 5.4), (8.0, 4.4)] {
                painter.circle_filled(p(x, y), 0.9 * s, color);
            }
            seg(p(7.0, 13.0), p(9.0, 13.0));
        }
        Icon::Logs => {
            let page = Rect::from_min_max(p(3.0, 1.5), p(13.0, 14.5));
            painter.rect_stroke(page, CornerRadius::same(2), line, StrokeKind::Middle);
            for y in [5.0, 8.0, 11.0] {
                seg(p(5.5, y), p(10.5, y));
            }
        }
        Icon::Record => {
            // A record button: a ring around a dot.
            painter.circle_stroke(p(8.0, 8.0), 6.5 * s, line);
            painter.circle_filled(p(8.0, 8.0), 3.5 * s, color);
        }
        Icon::Plus => {
            seg(p(8.0, 3.0), p(8.0, 13.0));
            seg(p(3.0, 8.0), p(13.0, 8.0));
        }
        Icon::Close => {
            seg(p(4.0, 4.0), p(12.0, 12.0));
            seg(p(12.0, 4.0), p(4.0, 12.0));
        }
        Icon::Trash => {
            seg(p(2.5, 4.0), p(13.5, 4.0));
            painter.add(Shape::line(
                vec![p(6.0, 4.0), p(6.0, 2.0), p(10.0, 2.0), p(10.0, 4.0)],
                line,
            ));
            painter.add(Shape::line(
                vec![p(4.0, 4.0), p(4.8, 14.0), p(11.2, 14.0), p(12.0, 4.0)],
                line,
            ));
            seg(p(6.8, 6.5), p(7.0, 11.5));
            seg(p(9.2, 6.5), p(9.0, 11.5));
        }
        Icon::More => {
            for x in [3.5, 8.0, 12.5] {
                painter.circle_filled(p(x, 8.0), 1.3 * s, color);
            }
        }
        Icon::Copy => {
            painter.rect_stroke(
                Rect::from_min_max(p(5.0, 5.0), p(14.0, 14.0)),
                CornerRadius::same(2),
                line,
                StrokeKind::Middle,
            );
            painter.add(Shape::line(
                vec![
                    p(11.0, 5.0),
                    p(11.0, 2.0),
                    p(2.0, 2.0),
                    p(2.0, 11.0),
                    p(5.0, 11.0),
                ],
                line,
            ));
        }
        Icon::Collection => {
            painter.circle_stroke(p(8.0, 8.0), 6.5 * s, line);
            painter.circle_stroke(p(8.0, 8.0), 2.6 * s, line);
            painter.circle_filled(p(8.0, 8.0), 0.8 * s, color);
        }
        Icon::Folder => {
            painter.add(Shape::closed_line(
                vec![
                    p(1.5, 4.0),
                    p(6.0, 4.0),
                    p(7.5, 5.5),
                    p(14.5, 5.5),
                    p(14.5, 13.5),
                    p(1.5, 13.5),
                ],
                line,
            ));
            seg(p(1.5, 7.5), p(14.5, 7.5));
        }
        Icon::Tag => {
            painter.add(Shape::closed_line(
                vec![
                    p(2.0, 2.0),
                    p(8.5, 2.0),
                    p(14.5, 8.0),
                    p(8.0, 14.5),
                    p(2.0, 8.5),
                ],
                line,
            ));
            painter.circle_filled(p(5.5, 5.5), 1.2 * s, color);
        }
        Icon::Clock => {
            painter.circle_stroke(p(8.0, 8.0), 6.5 * s, line);
            painter.add(Shape::line(
                vec![p(8.0, 4.0), p(8.0, 8.0), p(11.0, 10.0)],
                line,
            ));
        }
        Icon::Grid => {
            for (x, y) in [(2.0, 2.0), (9.0, 2.0), (2.0, 9.0), (9.0, 9.0)] {
                painter.rect_stroke(
                    Rect::from_min_size(p(x, y), vec2(5.0 * s, 5.0 * s)),
                    CornerRadius::same(1),
                    line,
                    StrokeKind::Middle,
                );
            }
        }
        Icon::Cue => {
            seg(p(8.0, 2.0), p(8.0, 14.5));
            painter.add(Shape::convex_polygon(
                vec![p(3.5, 2.0), p(12.5, 2.0), p(8.0, 6.5)],
                color,
                Stroke::NONE,
            ));
            seg(p(3.0, 14.5), p(13.0, 14.5));
        }
        Icon::Gear => {
            // Eight teeth around a ring.
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = a.sin_cos();
                seg(
                    p(8.0 + 4.6 * cos, 8.0 + 4.6 * sin),
                    p(8.0 + 6.8 * cos, 8.0 + 6.8 * sin),
                );
            }
            painter.circle_stroke(p(8.0, 8.0), 4.6 * s, line);
            painter.circle_stroke(p(8.0, 8.0), 1.8 * s, line);
        }
        Icon::Network => {
            let node = |x: f32, y: f32| Rect::from_center_size(p(x, y), vec2(4.6 * s, 3.6 * s));
            for (x, y) in [(8.0, 3.0), (3.5, 13.0), (12.5, 13.0)] {
                painter.rect_stroke(node(x, y), CornerRadius::same(1), line, StrokeKind::Middle);
            }
            seg(p(8.0, 4.8), p(8.0, 8.0));
            painter.add(Shape::line(
                vec![p(3.5, 11.2), p(3.5, 8.0), p(12.5, 8.0), p(12.5, 11.2)],
                line,
            ));
        }
        Icon::Search => {
            painter.circle_stroke(p(6.8, 6.8), 4.6 * s, line);
            seg(p(10.2, 10.2), p(14.0, 14.0));
        }
        Icon::ChevronLeft => {
            painter.add(Shape::line(
                vec![p(10.0, 3.0), p(5.0, 8.0), p(10.0, 13.0)],
                line,
            ));
        }
        Icon::ChevronRight => {
            painter.add(Shape::line(
                vec![p(6.0, 3.0), p(11.0, 8.0), p(6.0, 13.0)],
                line,
            ));
        }
    }
}

/// A frameless icon button with a hover background.
pub fn button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    let visuals = ui.style().interact(&response);
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(5), visuals.weak_bg_fill);
    }
    let color = if response.hovered() {
        super::theme::pal::TEXT
    } else {
        super::theme::pal::TEXT_DIM
    };
    paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(14.0, 14.0)),
        icon,
        *color,
    );
    response.on_hover_text(tooltip)
}

/// An icon button that opens a menu (with working submenus), like djay's ••• buttons.
pub fn menu<R>(
    ui: &mut Ui,
    icon: Icon,
    tooltip: &str,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> Response {
    let button = eframe::egui::Button::new("")
        .frame(false)
        .min_size(vec2(24.0, 24.0));
    let inner = eframe::egui::menu::menu_custom_button(ui, button, add_contents);
    let r = inner.response;
    let open = inner.inner.is_some();
    if r.hovered() || open {
        ui.painter().rect_filled(
            r.rect,
            CornerRadius::same(5),
            super::theme::pal::BG_CONTROL_HOVER,
        );
    }
    let color = if r.hovered() || open {
        super::theme::pal::TEXT
    } else {
        super::theme::pal::TEXT_DIM
    };
    paint(
        ui.painter(),
        Rect::from_center_size(r.rect.center(), vec2(14.0, 14.0)),
        icon,
        *color,
    );
    r.on_hover_text(tooltip)
}
