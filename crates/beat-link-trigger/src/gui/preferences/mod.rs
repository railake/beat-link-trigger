//! The Settings window (⌘,): a window of its own, laid out the way djay Pro
//! lays out its preferences and finished in the manner of Aside's windows.
//!
//! The layout follows the parts djay Pro's own binary names for its
//! preferences (read with REA): a sidebar of panes with colored icon tiles and
//! a search field (`DJPreferencesSidebarRow`, `DJPreferencesSidebarIcon`,
//! `DJPreferencesSearchTextField`), back and forward buttons
//! (`DJPreferencesHistoryButton`), a hero header on each pane
//! (`DJPreferencesHeroHeader`), grouped sections of rows, rows that lead to the
//! rest of the program (`DJPreferencesIndexRows`), a flash on the row a search
//! result leads to (`DJPreferencesRevealFlash`) and a bottom bar
//! (`DJPreferencesBottomBar`). The surfaces follow Aside's window style sheet:
//! groups are panels of the text color at 3% with 10-point corners and no
//! rim, secondary text is dimmer, and the main button is an inverted pill.
//!
//! Changes apply at once, exactly as on the library pages that share these
//! settings, and are saved with the working configuration.

mod index;
mod panes;

use super::icons::{self, Icon};
use super::theme::{self, pal};
use super::widgets::{self, Led};
use super::{Gui, Page};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, Frame, Galley, Id, Key,
    KeyboardShortcut, Layout, Margin, Modifiers, Rect, RichText, Sense, Shape, Stroke, Ui,
    UiBuilder, ViewportBuilder, ViewportClass, ViewportCommand, ViewportId,
};
use index::{History, Pane, Row};
use std::sync::Arc;

/// Opens the window, or brings it to the front.
pub(super) const OPEN_SETTINGS: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND, Key::Comma);
const CLOSE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::W);
const FIND: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::F);
const BACK: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::OpenBracket);
const FORWARD: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::CloseBracket);

const VIEWPORT: &str = "settings-window";
const DEFAULT_SIZE: egui::Vec2 = vec2(860.0, 620.0);
const MIN_SIZE: egui::Vec2 = vec2(700.0, 460.0);
const SIDEBAR_WIDTH: f32 = 220.0;
/// Room above the search field for the traffic lights, which sit over the
/// sidebar as in System Settings: the title bar is transparent on macOS.
const TRAFFIC_LIGHTS: f32 = if cfg!(target_os = "macos") {
    40.0
} else {
    12.0
};
/// The bar over the page, as tall as the main window's toolbar so its buttons
/// line up with the traffic lights.
const TOP_BAR: f32 = 34.0;
const BOTTOM_BAR: f32 = 46.0;
/// The widest the page's column grows.
const COLUMN: f32 = 600.0;
/// The shortest a row is.
const ROW_HEIGHT: f32 = 42.0;
/// How long the flash on a revealed row lasts, in seconds.
const FLASH: f64 = 1.6;

/// The Settings window's state.
pub(super) struct PreferencesState {
    pub open: bool,
    /// Bring the window to the front on its next frame.
    raise: bool,
    history: History,
    search: String,
    focus_search: bool,
    /// The row a search result led to, to scroll to and flash.
    reveal: Option<Reveal>,
    /// Text typed into fields, kept until it is applied.
    fields: panes::Fields,
}

impl Default for PreferencesState {
    fn default() -> Self {
        PreferencesState {
            open: false,
            raise: false,
            history: History::new(Pane::General),
            search: String::new(),
            focus_search: false,
            reveal: None,
            fields: panes::Fields::default(),
        }
    }
}

impl PreferencesState {
    /// Open the window, or bring it to the front.
    pub fn show(&mut self) {
        if !self.open {
            self.fields.reload();
        }
        self.open = true;
        self.raise = true;
    }

    /// Show the pane `row` is on, scrolled to it and flashing.
    fn reveal(&mut self, row: &Row, now: f64) {
        self.history.go(row.pane);
        self.search.clear();
        self.reveal = Some(Reveal {
            id: row.id,
            started: now,
        });
    }
}

/// A row to scroll to and flash, and when the flash started.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Reveal {
    id: &'static str,
    started: f64,
}

impl Gui {
    /// Draw the Settings window if it is open. Call once per frame.
    pub(super) fn preferences_window(&mut self, ctx: &egui::Context) {
        if !self.preferences.open {
            return;
        }
        let builder = ViewportBuilder::default()
            .with_title("Settings")
            .with_inner_size(DEFAULT_SIZE)
            .with_min_inner_size(MIN_SIZE)
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false);
        ctx.show_viewport_immediate(ViewportId::from_hash_of(VIEWPORT), builder, |ctx, class| {
            if class == ViewportClass::Embedded {
                let mut open = true;
                let frame = Frame::window(&ctx.style())
                    .inner_margin(Margin::ZERO)
                    .fill(pal::SHEET.get());
                egui::Window::new("Settings")
                    .open(&mut open)
                    .frame(frame)
                    .default_size(DEFAULT_SIZE * 0.85)
                    .show(ctx, |ui| self.preferences_ui(ui, 12.0));
                self.preferences.open &= open;
                return;
            }
            if std::mem::take(&mut self.preferences.raise) {
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            self.preferences_keys(ctx);
            egui::CentralPanel::default()
                .frame(Frame::new().fill(pal::SHEET.get()))
                .show(ctx, |ui| self.preferences_ui(ui, TRAFFIC_LIGHTS));
            if ctx.input(|i| i.viewport().close_requested()) {
                self.preferences.open = false;
            }
        });
    }

    fn preferences_keys(&mut self, ctx: &egui::Context) {
        let (close, find, back, forward, escape) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&CLOSE),
                i.consume_shortcut(&FIND),
                i.consume_shortcut(&BACK),
                i.consume_shortcut(&FORWARD),
                i.consume_key(Modifiers::NONE, Key::Escape),
            )
        });
        let p = &mut self.preferences;
        if close {
            p.open = false;
        }
        if find {
            p.focus_search = true;
        }
        if back {
            p.history.go_back();
        }
        if forward {
            p.history.go_forward();
        }
        if escape && !p.search.is_empty() {
            p.search.clear();
        }
    }

    /// The window's contents: sidebar, bars and page. `top_inset` keeps the
    /// sidebar's search field clear of the traffic lights.
    fn preferences_ui(&mut self, ui: &mut Ui, top_inset: f32) {
        let sidebar = Frame::new()
            .fill(pal::BG_SIDEBAR.get())
            .inner_margin(Margin {
                left: 10,
                right: 10,
                top: top_inset as i8,
                bottom: 10,
            });
        egui::SidePanel::left("settings-sidebar")
            .frame(sidebar)
            .exact_width(SIDEBAR_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                // The frame's top margin already moved max_rect below the
                // traffic-light strip; drag from the strip above it.
                let r = ui.max_rect();
                drag_window(
                    ui,
                    Rect::from_min_max(
                        pos2(r.left(), r.top() - top_inset),
                        pos2(r.right(), r.top()),
                    ),
                    "settings-sidebar-drag",
                );
                self.preferences_sidebar(ui);
            });
        let edge = Stroke::new(1.0_f32, pal::PANEL_HAIRLINE.get());
        let bottom = Frame::new()
            .fill(pal::SHEET.get())
            .inner_margin(Margin::symmetric(18, 0));
        egui::TopBottomPanel::bottom("settings-bottom")
            .frame(bottom)
            .exact_height(BOTTOM_BAR)
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                ui.painter()
                    .hline(ui.max_rect().x_range(), ui.max_rect().top(), edge);
                self.preferences_bottom_bar(ui);
            });
        let top = Frame::new()
            .fill(pal::SHEET.get())
            .inner_margin(Margin::symmetric(12, 0));
        egui::TopBottomPanel::top("settings-top")
            .frame(top)
            .exact_height(TOP_BAR)
            .show_separator_line(false)
            .show_inside(ui, |ui| self.preferences_top_bar(ui));
        egui::CentralPanel::default()
            .frame(Frame::new().fill(pal::SHEET.get()))
            .show_inside(ui, |ui| {
                if self.preferences.search.trim().is_empty() {
                    self.preferences_page(ui);
                } else {
                    self.search_results(ui);
                }
            });
        // The sidebar meets the page along a hairline.
        let line = ui.max_rect().left() + SIDEBAR_WIDTH;
        ui.painter().vline(line, ui.max_rect().y_range(), edge);
    }

    fn preferences_sidebar(&mut self, ui: &mut Ui) {
        let matches = index::search(&self.preferences.search);
        let searching = !self.preferences.search.trim().is_empty();
        search_field(
            ui,
            &mut self.preferences.search,
            &mut self.preferences.focus_search,
            matches.first().copied().copied(),
            &mut self.preferences.reveal,
            &mut self.preferences.history,
        );
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        for pane in Pane::ALL {
            if pane.starts_group() {
                ui.add_space(12.0);
            }
            // While searching, the panes without a match fade back.
            let dim = searching && !matches.iter().any(|r| r.pane == pane);
            let selected = !searching && self.preferences.history.current() == pane;
            if sidebar_row(ui, pane, selected, dim).clicked() {
                self.preferences.search.clear();
                self.preferences.history.go(pane);
            }
        }
    }

    fn preferences_top_bar(&mut self, ui: &mut Ui) {
        drag_window(ui, ui.max_rect(), "settings-top-drag");
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let history = &mut self.preferences.history;
            let shortcut = |s: &KeyboardShortcut| ui.ctx().format_shortcut(s);
            let (back_tip, forward_tip) = (
                format!("Back ({})", shortcut(&BACK)),
                format!("Forward ({})", shortcut(&FORWARD)),
            );
            if history_button(ui, Icon::ChevronLeft, history.can_go_back(), &back_tip).clicked() {
                history.go_back();
            }
            if history_button(
                ui,
                Icon::ChevronRight,
                history.can_go_forward(),
                &forward_tip,
            )
            .clicked()
            {
                history.go_forward();
            }
            ui.add_space(8.0);
            let title = if self.preferences.search.trim().is_empty() {
                history.current().title().to_string()
            } else {
                "Search".to_string()
            };
            ui.label(RichText::new(title).size(13.5).color(pal::TEXT));
        });
    }

    fn preferences_bottom_bar(&mut self, ui: &mut Ui) {
        ui.horizontal_centered(|ui| {
            // Quitting always writes the working preferences (see main.rs); an
            // opened .bltj is only written by Save / Save Now.
            let path = crate::config::default_preferences_path();
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            ui.label(
                RichText::new(format!(
                    "Changes apply right away and are saved to {name} when you quit."
                ))
                .size(11.5)
                .color(pal::TEXT_FAINT),
            )
            .on_hover_text(path.display().to_string());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if inverted_pill(ui, "Done").clicked() {
                    self.preferences.open = false;
                }
            });
        });
    }

    /// The pane showing: its hero header and its groups of settings.
    fn preferences_page(&mut self, ui: &mut Ui) {
        let pane = self.preferences.history.current();
        let now = ui.input(|i| i.time);
        let reveal = self.preferences.reveal.filter(|r| now - r.started < FLASH);
        if reveal.is_some() {
            ui.ctx().request_repaint();
        } else {
            self.preferences.reveal = None;
        }
        egui::ScrollArea::vertical()
            .id_salt(("settings-page", pane))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                column(ui, |ui| {
                    ui.add_space(18.0);
                    hero(ui, pane);
                    ui.add_space(14.0);
                    self.pane_ui(ui, pane, reveal);
                    ui.add_space(24.0);
                });
            });
    }

    fn search_results(&mut self, ui: &mut Ui) {
        let query = self.preferences.search.trim().to_string();
        let found = index::search(&query);
        let now = ui.input(|i| i.time);
        egui::ScrollArea::vertical()
            .id_salt("settings-search")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                column(ui, |ui| {
                    ui.add_space(18.0);
                    if found.is_empty() {
                        ui.vertical_centered(|ui| {
                            ui.add_space(60.0);
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(
                                    ui.cursor().center_top() + vec2(0.0, 18.0),
                                    vec2(34.0, 34.0),
                                ),
                                Icon::Search,
                                pal::TEXT_FAINT.get(),
                            );
                            ui.add_space(46.0);
                            ui.label(
                                RichText::new(format!("No settings match “{query}”"))
                                    .size(17.0)
                                    .color(pal::TEXT),
                            );
                            ui.label(
                                RichText::new("Try a word such as port, waveform, theme or MP3.")
                                    .color(pal::TEXT_DIM),
                            );
                        });
                        return;
                    }
                    let count = found.len();
                    ui.label(
                        RichText::new(format!(
                            "{count} result{}",
                            if count == 1 { "" } else { "s" }
                        ))
                        .size(12.5)
                        .color(pal::TEXT_DIM),
                    );
                    ui.add_space(6.0);
                    for pane in Pane::ALL {
                        let rows: Vec<&Row> =
                            found.iter().copied().filter(|r| r.pane == pane).collect();
                        if rows.is_empty() {
                            continue;
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                            paint_tile(ui.painter(), rect, pane, 4);
                            ui.label(RichText::new(pane.title()).size(13.0).color(pal::TEXT));
                        });
                        ui.add_space(4.0);
                        panel(ui, |ui| {
                            for (i, row) in rows.iter().enumerate() {
                                if i > 0 {
                                    hairline(ui);
                                }
                                if result_row(ui, row).clicked() {
                                    self.preferences.reveal(row, now);
                                }
                            }
                        });
                    }
                });
            });
    }
}

/// Let the window be dragged by `rect`, wherever nothing drawn later takes the
/// mouse: the title bar is transparent, so these strips stand in for it.
fn drag_window(ui: &mut Ui, rect: Rect, id: &str) {
    let response = ui.interact(rect, Id::new(id), Sense::click_and_drag());
    if response.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

/// The search field atop the sidebar. Return opens the first result.
fn search_field(
    ui: &mut Ui,
    text: &mut String,
    focus: &mut bool,
    first: Option<Row>,
    reveal: &mut Option<Reveal>,
    history: &mut History,
) {
    let frame = Frame::new()
        .fill(pal::CHROME_CONTROL.get())
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin {
            left: 8,
            right: 6,
            top: 4,
            bottom: 4,
        });
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (rect, _) = ui.allocate_exact_size(vec2(13.0, 18.0), Sense::hover());
            icons::paint(
                ui.painter(),
                Rect::from_center_size(rect.center(), vec2(12.0, 12.0)),
                Icon::Search,
                pal::TEXT_FAINT.get(),
            );
            // Right to left, so the clear button is placed first and the text
            // takes only the width left beside it. The field keeps its own id,
            // or the button appearing would move it and lose its focus.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !text.is_empty() && icons::button(ui, Icon::Close, "Clear the search").clicked()
                {
                    text.clear();
                }
                let edit = egui::TextEdit::singleline(text)
                    .id(Id::new("settings-search"))
                    .hint_text("Search")
                    .frame(false)
                    .desired_width(ui.available_width())
                    .margin(Margin::ZERO);
                let response = ui.add(edit);
                if std::mem::take(focus) {
                    response.request_focus();
                }
                if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    if let Some(row) = first {
                        history.go(row.pane);
                        *reveal = Some(Reveal {
                            id: row.id,
                            started: ui.input(|i| i.time),
                        });
                        text.clear();
                    }
                }
            });
        });
    });
}

fn sidebar_row(ui: &mut Ui, pane: Pane, selected: bool, dim: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::R_MED + 1),
            pal::CHROME_CONTROL_ACTIVE,
        );
    } else if response.hovered() {
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::R_MED + 1),
            pal::CHROME_CONTROL_HOVER,
        );
    }
    let fade = if dim { 0.35 } else { 1.0 };
    let tile = Rect::from_center_size(rect.left_center() + vec2(17.0, 0.0), vec2(22.0, 22.0));
    paint_tile(&painter.clone().with_clip_rect(rect), tile, pane, 6);
    if dim {
        painter.rect_filled(
            tile,
            CornerRadius::same(6),
            pal::BG_SIDEBAR.get().gamma_multiply(0.65),
        );
    }
    let text = if selected {
        pal::TEXT.get()
    } else {
        pal::TEXT.get().gamma_multiply(0.86 * fade)
    };
    painter.text(
        rect.left_center() + vec2(36.0, 0.0),
        Align2::LEFT_CENTER,
        pane.title(),
        theme::display_font(13.0),
        text,
    );
    response
}

/// A pane's icon on its colored tile.
fn paint_tile(painter: &egui::Painter, rect: Rect, pane: Pane, radius: u8) {
    painter.rect_filled(rect, CornerRadius::same(radius), pane.tint());
    // A sheen across the top, as on System Settings' tiles.
    let sheen = Rect::from_min_max(rect.min, pos2(rect.max.x, rect.center().y));
    painter.rect_filled(
        sheen,
        CornerRadius {
            nw: radius,
            ne: radius,
            sw: 0,
            se: 0,
        },
        Color32::from_white_alpha(18),
    );
    icons::paint(
        painter,
        rect.shrink(rect.width() * 0.2),
        pane.icon(),
        Color32::WHITE,
    );
}

fn history_button(ui: &mut Ui, icon: Icon, enabled: bool, tooltip: &str) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(26.0, 24.0), sense);
    if enabled && response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), pal::CHROME_CONTROL_HOVER);
    }
    let color = if enabled {
        pal::TEXT_DIM.get()
    } else {
        pal::TEXT_FAINT.get().gamma_multiply(0.5)
    };
    icons::paint(
        ui.painter(),
        Rect::from_center_size(rect.center(), vec2(13.0, 13.0)),
        icon,
        color,
    );
    if enabled {
        response.on_hover_text(tooltip)
    } else {
        response
    }
}

/// Aside's main button: a pill in the text color, its label in the page's.
fn inverted_pill(ui: &mut Ui, text: &str) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        theme::display_font(13.5),
        pal::SHEET.get(),
    );
    let (rect, response) =
        ui.allocate_exact_size(vec2(galley.size().x + 36.0, 28.0), Sense::click());
    let fill = if response.is_pointer_button_down_on() {
        pal::TEXT.get().gamma_multiply(0.75)
    } else if response.hovered() {
        pal::TEXT.get().gamma_multiply(0.88)
    } else {
        pal::TEXT.get()
    };
    ui.painter().rect_filled(rect, CornerRadius::same(14), fill);
    ui.painter().galley(
        rect.center() - galley.size() / 2.0,
        galley,
        pal::SHEET.get(),
    );
    response
}

/// The page's centered column.
fn column(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    let width = (ui.available_width() - 48.0).clamp(200.0, COLUMN);
    let left = ((ui.available_width() - width) / 2.0).max(0.0);
    ui.horizontal(|ui| {
        ui.add_space(left);
        ui.vertical(|ui| {
            ui.set_width(width);
            content(ui);
        });
    });
}

/// The pane's icon, title and summary, centered at the top of its page.
fn hero(ui: &mut Ui, pane: Pane) {
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(60.0, 60.0), Sense::hover());
        paint_tile(ui.painter(), rect, pane, 14);
        ui.add_space(8.0);
        ui.label(RichText::new(pane.title()).size(24.0).color(pal::TEXT));
        ui.add_space(2.0);
        ui.set_max_width(440.0);
        ui.add(
            egui::Label::new(
                RichText::new(pane.summary())
                    .size(13.0)
                    .color(pal::TEXT_DIM),
            )
            .wrap(),
        );
    });
}

/// An Aside panel: the text color at 3%, rounded, with no rim.
fn panel<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(pal::PANEL.get())
        .corner_radius(CornerRadius::same(theme::R_LARGE))
        .inner_margin(Margin::symmetric(14, 0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            content(ui)
        })
        .inner
}

fn hairline(ui: &mut Ui) {
    let y = ui.cursor().top();
    ui.painter().hline(
        ui.max_rect().x_range(),
        y,
        Stroke::new(1.0_f32, pal::PANEL_HAIRLINE.get()),
    );
}

/// A titled group of settings on a panel, one row under the next.
fn section(ui: &mut Ui, title: &str, reveal: Option<Reveal>, add_rows: impl FnOnce(&mut Rows<'_>)) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.add_space(4.0);
        ui.label(RichText::new(title).size(13.0).color(pal::TEXT));
    });
    ui.add_space(6.0);
    panel(ui, |ui| {
        add_rows(&mut Rows {
            ui,
            reveal,
            count: 0,
        })
    });
}

/// The rows of a [`section`], with hairlines between them.
struct Rows<'a> {
    ui: &'a mut Ui,
    reveal: Option<Reveal>,
    count: usize,
}

impl Rows<'_> {
    /// A setting: its label and help on the left, `control` on the right.
    fn row(&mut self, row: &Row, control: impl FnOnce(&mut Ui)) {
        self.row_detail(row, None, control);
    }

    /// [`Rows::row`] with a line of live detail (a status, a path) under the help.
    fn row_detail(&mut self, row: &Row, detail: Option<&str>, control: impl FnOnce(&mut Ui)) {
        self.labelled(row, None, row.label, row.help, detail, control);
    }

    /// A live status: an LED, what it means and what to do about it (`control`).
    fn status(
        &mut self,
        row: &Row,
        led: (Color32, Led),
        title: &str,
        detail: &str,
        control: impl FnOnce(&mut Ui),
    ) {
        self.labelled(row, Some(led), title, detail, None, control);
    }

    fn labelled(
        &mut self,
        row: &Row,
        led: Option<(Color32, Led)>,
        label: &str,
        help: &str,
        detail: Option<&str>,
        control: impl FnOnce(&mut Ui),
    ) {
        let flash = self.begin();
        let ui = &mut *self.ui;
        let width = ui.available_width();
        let indent = if led.is_some() { 24.0 } else { 0.0 };
        let text_width = (width * 0.5).clamp(170.0, 300.0) - indent;
        let text = label_block(ui, label, help, detail, text_width);
        let height = (text.height + 20.0).max(ROW_HEIGHT);
        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        if let Some((color, state)) = led {
            widgets::paint_led(
                ui.painter(),
                rect.left_center() + vec2(7.0, 0.0),
                4.5,
                color,
                state,
            );
        }
        text.paint(
            ui.painter(),
            pos2(rect.left() + indent, rect.center().y - text.height / 2.0),
        );
        let controls = Rect::from_min_max(
            pos2(rect.left() + indent + text_width + 12.0, rect.top()),
            rect.max,
        );
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(controls)
                .layout(Layout::right_to_left(Align::Center)),
        );
        control(&mut child);
        self.end(row.id, flash, rect);
    }

    /// A setting whose control needs the whole width, under its label.
    fn wide(&mut self, row: &Row, content: impl FnOnce(&mut Ui)) {
        let flash = self.begin();
        let ui = &mut *self.ui;
        let top = ui.cursor().top();
        ui.add_space(11.0);
        let text = label_block(ui, row.label, row.help, None, ui.available_width());
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), text.height), Sense::hover());
        text.paint(ui.painter(), rect.min);
        ui.add_space(10.0);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            content(ui);
        });
        ui.add_space(12.0);
        let rect = Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.cursor().top());
        self.end(row.id, flash, rect);
    }

    /// A row leading elsewhere in the program, as djay's index rows do.
    /// Returns true when clicked.
    fn link(&mut self, row: &Row, to: &str) -> bool {
        let flash = self.begin();
        let ui = &mut *self.ui;
        let width = ui.available_width();
        let text = label_block(ui, row.label, row.help, None, (width - 150.0).max(160.0));
        let (rect, response) = ui.allocate_exact_size(
            vec2(width, (text.height + 20.0).max(ROW_HEIGHT)),
            Sense::click(),
        );
        if response.hovered() {
            ui.painter().rect_filled(
                rect.expand2(vec2(8.0, -3.0)),
                CornerRadius::same(theme::R_MED),
                pal::CHROME_CONTROL,
            );
        }
        text.paint(
            ui.painter(),
            pos2(rect.left(), rect.center().y - text.height / 2.0),
        );
        let chevron =
            Rect::from_center_size(rect.right_center() - vec2(6.0, 0.0), vec2(11.0, 11.0));
        icons::paint(
            ui.painter(),
            chevron,
            Icon::ChevronRight,
            pal::TEXT_FAINT.get(),
        );
        let color = if response.hovered() {
            pal::ACCENT.get()
        } else {
            pal::TEXT_DIM.get()
        };
        ui.painter().text(
            chevron.left_center() - vec2(6.0, 0.0),
            Align2::RIGHT_CENTER,
            to,
            theme::display_font(12.5),
            color,
        );
        self.end(row.id, flash, rect);
        response.clicked()
    }

    /// The hairline above every row but the first, and a slot for the flash.
    fn begin(&mut self) -> egui::layers::ShapeIdx {
        if self.count > 0 {
            hairline(self.ui);
        }
        self.count += 1;
        self.ui.painter().add(Shape::Noop)
    }

    /// Flash the row if a search result led to it, scrolling it into view once.
    fn end(&mut self, id: &str, flash: egui::layers::ShapeIdx, rect: Rect) {
        let Some(reveal) = self.reveal.filter(|r| r.id == id) else {
            return;
        };
        let ui = &mut *self.ui;
        let scrolled = Id::new(("settings-revealed", reveal.started.to_bits()));
        if !ui
            .ctx()
            .data_mut(|d| std::mem::replace(d.get_temp_mut_or(scrolled, false), true))
        {
            ui.scroll_to_rect(rect, Some(Align::Center));
        }
        let t = ((ui.input(|i| i.time) - reveal.started) / FLASH) as f32;
        // Up quickly, then a slow fade.
        let strength = if t < 0.12 {
            t / 0.12
        } else {
            (1.0 - (t - 0.12) / 0.88).max(0.0)
        };
        let area = rect.expand2(vec2(8.0, -2.0));
        let accent = pal::ACCENT.get();
        ui.painter().set(
            flash,
            Shape::rect_filled(
                area,
                CornerRadius::same(theme::R_MED + 1),
                accent.gamma_multiply(0.22 * strength),
            ),
        );
        ui.painter().rect_stroke(
            area,
            CornerRadius::same(theme::R_MED + 1),
            Stroke::new(1.5_f32, accent.gamma_multiply(0.8 * strength)),
            egui::StrokeKind::Inside,
        );
    }
}

/// A row's label, help and detail, laid out to `width` but not yet painted.
struct LabelBlock {
    lines: Vec<(Arc<Galley>, f32)>,
    height: f32,
}

fn label_block(ui: &Ui, label: &str, help: &str, detail: Option<&str>, width: f32) -> LabelBlock {
    let painter = ui.painter();
    let mut lines = vec![(
        painter.layout(
            label.to_string(),
            theme::display_font(13.0),
            pal::TEXT.get(),
            width,
        ),
        0.0,
    )];
    if !help.is_empty() {
        lines.push((
            painter.layout(
                help.to_string(),
                theme::display_font(11.5),
                pal::TEXT_FAINT.get(),
                width,
            ),
            2.0,
        ));
    }
    if let Some(detail) = detail.filter(|d| !d.is_empty()) {
        lines.push((
            painter.layout(
                detail.to_string(),
                theme::display_font(11.5),
                pal::TEXT_DIM.get(),
                width,
            ),
            3.0,
        ));
    }
    let height = lines.iter().map(|(g, gap)| g.size().y + gap).sum();
    LabelBlock { lines, height }
}

impl LabelBlock {
    fn paint(&self, painter: &egui::Painter, at: egui::Pos2) {
        let mut y = at.y;
        for (galley, gap) in &self.lines {
            y += gap;
            let h = galley.size().y;
            painter.galley(pos2(at.x, y), galley.clone(), pal::TEXT.get());
            y += h;
        }
    }
}

/// One search result: where the setting is, and what it does.
fn result_row(ui: &mut Ui, row: &Row) -> egui::Response {
    let width = ui.available_width();
    let painter = ui.painter();
    let title = painter.layout_no_wrap(
        row.label.to_string(),
        theme::display_font(13.0),
        pal::TEXT.get(),
    );
    let path = painter.layout_no_wrap(
        format!("{} › {}", row.pane.title(), row.section),
        theme::display_font(11.5),
        pal::TEXT_FAINT.get(),
    );
    let help = (!row.help.is_empty()).then(|| {
        painter.layout(
            row.help.to_string(),
            theme::display_font(11.5),
            pal::TEXT_DIM.get(),
            width - 40.0,
        )
    });
    let height = 18.0 + title.size().y + 2.0 + help.as_ref().map_or(0.0, |h| h.size().y + 2.0);
    let (rect, response) =
        ui.allocate_exact_size(vec2(width, height.max(ROW_HEIGHT)), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(
            rect.expand2(vec2(8.0, -3.0)),
            CornerRadius::same(theme::R_MED),
            pal::CHROME_CONTROL,
        );
    }
    let painter = ui.painter();
    let mut y = rect.top() + 9.0;
    let title_width = title.size().x;
    painter.galley(pos2(rect.left(), y), title.clone(), pal::TEXT.get());
    painter.galley(
        pos2(
            rect.left() + title_width + 8.0,
            y + (title.size().y - path.size().y) / 2.0,
        ),
        path,
        pal::TEXT_FAINT.get(),
    );
    y += title.size().y + 2.0;
    if let Some(help) = help {
        painter.galley(pos2(rect.left(), y), help, pal::TEXT_DIM.get());
    }
    icons::paint(
        painter,
        Rect::from_center_size(rect.right_center() - vec2(6.0, 0.0), vec2(11.0, 11.0)),
        Icon::ChevronRight,
        pal::TEXT_FAINT.get(),
    );
    response
}

impl Gui {
    /// Show a library page in the main window and bring that window forward,
    /// for the rows that lead out of Settings.
    fn show_in_main_window(&mut self, ctx: &egui::Context, page: Page) {
        self.page = page;
        ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Focus);
    }
}
