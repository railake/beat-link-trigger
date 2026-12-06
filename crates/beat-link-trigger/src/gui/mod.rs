//! The desktop user interface, built with egui and laid out like djay Pro: a
//! toolbar across the top, the players as decks with their waveforms below it, and
//! a library underneath whose source list (on the left) chooses what the page on
//! the right shows: triggers, shows, Ableton Link, the overlay and playlist
//! services, player remote control, Opus Quad archives and the monitors.
//!
//! Everything the Java version's separate windows offered lives in that single
//! window; expression editors open in one tabbed editor window.

mod actions;
#[cfg(target_os = "macos")]
mod appkit;
mod cdj_display;
mod cdj_screen;
mod collection;
mod cue_marks;
mod decks;
mod dialogs;
mod editor;
mod glass;
mod icons;
mod mixer;
mod mixer_controls;
mod monitor;
mod native_chrome;
mod players;
mod playhead;
mod preferences;
mod presets;
mod recorder;
mod rule_editor;
mod services;
mod shows;
mod theme;
mod triggers;
mod waveform;
mod widgets;

use crate::app::{App, OnlineState};
use crate::config::Settings;
use actions::ChromeAction;
use eframe::egui::{
    self, vec2, Color32, CornerRadius, Frame, Key, KeyboardShortcut, Margin, Modifiers, RichText,
    Sense, Stroke,
};
use icons::Icon;
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::pal;
use widgets::Led;

/// What the library area is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Triggers,
    GlobalExpressions,
    /// An open show, by index into `App::shows`.
    Show(usize),
    Link,
    Overlay,
    Playlist,
    Recorder,
    Remote,
    Archives,
    /// The DJM mixer's faders, knobs and effects.
    Mixer,
    Monitor,
    Logs,
    /// The rekordbox collection: playlists, My Tags and the rest, to load tracks from.
    Rekordbox,
    /// The rekordbox libraries on the USB and SD media in the players.
    Media,
}

/// How much room the decks take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeckView {
    /// Deck cards plus the scrolling waveforms.
    Waveforms,
    /// Just the deck cards.
    Decks,
    /// Hide the decks to give the library the whole window.
    Hidden,
}

const SAVE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
const SAVE_AS: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::S);
const OPEN: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
const NEW_TRIGGER: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::N);
const TOGGLE_ONLINE: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::K);
const CYCLE_VIEW: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::D);
/// Tall enough for the macOS traffic lights to sit centered in it.
const TOOLBAR_HEIGHT: f32 = 32.0;
/// The window's size on a screen with room for it.
const DEFAULT_WINDOW_SIZE: egui::Vec2 = vec2(1440.0, 920.0);
const MIN_WINDOW_SIZE: egui::Vec2 = vec2(980.0, 620.0);
/// Room left around the window on a screen too small for the default size, for
/// the menu bar and Dock (or taskbar), and the window's own decorations.
const SCREEN_MARGIN: egui::Vec2 = vec2(80.0, 140.0);

/// The GUI state.
pub struct Gui {
    app: Arc<App>,
    page: Page,
    deck_view: DeckView,
    decks: decks::DeckState,
    triggers: triggers::TriggerPage,
    shows: shows::ShowPages,
    editor: editor::Editors,
    dialogs: dialogs::Dialogs,
    players: players::PlayersState,
    services: services::ServicesState,
    recorder: recorder::RecorderState,
    monitor: monitor::MonitorState,
    /// The CDJ Screens window and its remote controls.
    cdj_screen: cdj_screen::CdjScreenState,
    /// The Settings window.
    preferences: preferences::PreferencesState,
    /// The rekordbox Collection page.
    collection: collection::CollectionPage,
    /// The Player Media page.
    media: collection::MediaPage,
    midi_outputs: Vec<String>,
    last_midi_scan: Instant,
    /// Text to put on the clipboard at the end of the frame.
    pending_copy: Option<String>,
    themed: bool,
    /// The appearance last handed to the native window chrome: the choice in
    /// Settings, and whether that came out light.
    appearance: Option<(crate::config::Appearance, bool)>,
    /// Liquid Glass sits behind the window (see [`glass`]), so the chrome leaves
    /// the window transparent to let it show.
    glass: bool,
    /// The native macOS toolbar and menu bar, which replace egui's toolbar.
    native_chrome: Option<native_chrome::NativeChrome>,
    /// Whether the window has been checked against the screen it opened on
    /// (see [`Gui::fit_window_to_screen`]).
    window_fitted: bool,
    /// Set once the user chose to quit with unsaved shows or expressions, so the
    /// close that follows is let through instead of asked about again.
    quit_confirmed: bool,
}

impl Gui {
    pub fn new(app: Arc<App>) -> Gui {
        let midi_outputs = app.outputs.midi.list_outputs();
        let players = players::PlayersState::new(&app);
        let services = services::ServicesState::new(&app);
        let collection = collection::CollectionPage::new(app.clone());
        let media = collection::MediaPage::new(app.clone());
        app.mixer.start();
        Gui {
            app,
            page: Page::Triggers,
            deck_view: DeckView::Waveforms,
            decks: decks::DeckState::default(),
            triggers: triggers::TriggerPage::default(),
            shows: shows::ShowPages::default(),
            editor: editor::Editors::default(),
            dialogs: dialogs::Dialogs::default(),
            players,
            collection,
            media,
            services,
            monitor: monitor::MonitorState::default(),
            recorder: recorder::RecorderState::default(),
            cdj_screen: cdj_screen::CdjScreenState::default(),
            preferences: preferences::PreferencesState::default(),
            midi_outputs,
            last_midi_scan: Instant::now(),
            pending_copy: None,
            themed: false,
            appearance: None,
            glass: false,
            native_chrome: None,
            window_fitted: false,
            quit_confirmed: false,
        }
    }

    /// Shrink the window to fit its screen if it opened larger than it: the
    /// default size is chosen before the screen is known, and a window taller
    /// than the screen leaves its bottom edge, and so its resize handle, out of
    /// reach. Done once, as soon as the screen's size is known.
    fn fit_window_to_screen(&mut self, ctx: &egui::Context) {
        if self.window_fitted {
            return;
        }
        let (monitor, outer) = ctx.input(|i| (i.viewport().monitor_size, i.viewport().outer_rect));
        let Some(monitor) = monitor.filter(|m| m.x > 0.0 && m.y > 0.0) else {
            return;
        };
        self.window_fitted = true;
        let usable = (monitor - SCREEN_MARGIN).max(MIN_WINDOW_SIZE);
        let current = outer.map_or(DEFAULT_WINDOW_SIZE, |r| r.size());
        if current.x <= usable.x && current.y <= usable.y {
            return;
        }
        let size = current.min(usable);
        log::debug!(
            "Shrinking the window from {current:?} to {size:?} to fit a {monitor:?} screen"
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        // Centred, but clear of the menu bar.
        let position = ((monitor - size) / 2.0).max(vec2(0.0, SCREEN_MARGIN.y / 4.0));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(position.to_pos2()));
    }

    /// The frame of a chrome panel (toolbar, source list, footer): bare over
    /// Liquid Glass so the glass shows, otherwise an opaque bar with an edge.
    fn chrome_frame(&self, fill: Color32, edge: Color32) -> Frame {
        if self.glass {
            Frame::new()
        } else {
            Frame::new().fill(fill).stroke(Stroke::new(1.0_f32, edge))
        }
    }

    fn ok(&mut self, text: impl Into<String>) {
        self.dialogs.toast(dialogs::Tone::Ok, text);
    }

    fn err(&mut self, text: impl Into<String>) {
        self.dialogs.toast(dialogs::Tone::Error, text);
    }

    fn info(&mut self, text: impl Into<String>) {
        self.dialogs.toast(dialogs::Tone::Info, text);
    }

    fn refresh_midi_outputs(&mut self) {
        self.midi_outputs = self.app.outputs.midi.list_outputs();
        self.last_midi_scan = Instant::now();
    }

    // ------------------------------------------------------------------ file actions

    fn save(&mut self) {
        match self.app.save(None) {
            Ok(p) => self.ok(format!("Saved {}", dialogs::short_path(&p))),
            Err(e) => self.err(format!("Unable to save: {e}")),
        }
    }

    fn save_as(&mut self) {
        if let Some(p) = self.dialogs.save_file(
            "Save Triggers",
            "Beat Link Trigger file",
            &[crate::config::TRIGGER_FILE_EXTENSION],
            "triggers.bltj",
            dialogs::PathAction::SaveTriggers,
        ) {
            self.perform_path_action(dialogs::PathAction::SaveTriggers, p);
        }
    }

    fn open(&mut self) {
        if let Some(p) = self.dialogs.open_file(
            "Open Triggers",
            "Trigger files",
            &["bltj", "blt"],
            dialogs::PathAction::OpenTriggers,
        ) {
            self.perform_path_action(dialogs::PathAction::OpenTriggers, p);
        }
    }

    fn new_show(&mut self) {
        if let Some(p) = self.dialogs.save_file(
            "New Show",
            "Beat Link Trigger show",
            &[crate::shows::SHOW_FILE_EXTENSION],
            "show.blsj",
            dialogs::PathAction::NewShow,
        ) {
            self.perform_path_action(dialogs::PathAction::NewShow, p);
        }
    }

    fn open_show(&mut self) {
        if let Some(p) = self.dialogs.open_file(
            "Open Show",
            "Show files",
            &["blsj", "bls"],
            dialogs::PathAction::OpenShow,
        ) {
            self.perform_path_action(dialogs::PathAction::OpenShow, p);
        }
    }

    fn write_report(&mut self) {
        if let Some(p) = self.dialogs.save_file(
            "Write Expression Report",
            "HTML",
            &["html"],
            "expression-report.html",
            dialogs::PathAction::Report,
        ) {
            self.perform_path_action(dialogs::PathAction::Report, p);
        }
    }

    /// Carry out a file action once its path is known (from a panel or the typed
    /// path fallback).
    fn perform_path_action(&mut self, action: dialogs::PathAction, path: std::path::PathBuf) {
        use dialogs::PathAction;
        let result = match action {
            PathAction::OpenTriggers => self.app.load_file(&path).map(|_| {
                self.triggers.selected = None;
                self.refresh_clean_tabs();
                format!("Loaded {}", dialogs::short_path(&path))
            }),
            PathAction::SaveTriggers => {
                let p = if path.extension().is_none() {
                    path.with_extension(crate::config::TRIGGER_FILE_EXTENSION)
                } else {
                    path.clone()
                };
                self.app
                    .save(Some(&p))
                    .map(|p| format!("Saved {}", dialogs::short_path(&p)))
            }
            PathAction::OpenShow => self.app.open_show(&path).map(|r| {
                self.go_to_show(&r);
                format!("Opened show {}", r.title())
            }),
            PathAction::NewShow => self.app.new_show(&path).map(|r| {
                self.go_to_show(&r);
                format!("Created show {}", r.title())
            }),
            PathAction::Report => std::fs::write(&path, self.app.expression_report())
                .map(|_| format!("Wrote {}", dialogs::short_path(&path))),
        };
        match result {
            Ok(m) => self.ok(m),
            Err(e) => self.err(format!("{}: {e}", action.failure())),
        }
    }

    fn go_to_show(&mut self, runner: &Arc<crate::shows::ShowRunner>) {
        if let Some(i) = self
            .app
            .shows
            .read()
            .iter()
            .position(|r| Arc::ptr_eq(r, runner))
        {
            self.page = Page::Show(i);
        }
    }

    fn toggle_online(&mut self) {
        match self.app.online_state() {
            OnlineState::Offline | OnlineState::Failed => self.connect(),
            OnlineState::Connecting | OnlineState::Online => self.disconnect(),
        }
    }

    /// Start looking for the DJ Link network (a no-op if already connecting or online).
    fn connect(&mut self) {
        self.app.go_online();
        self.info("Looking for DJ Link devices…");
    }

    fn disconnect(&mut self) {
        self.app.go_offline();
        self.info("Disconnected from the DJ Link network.");
    }

    /// The app-wide keyboard shortcuts. On macOS the menu bar takes all but ⌘K
    /// before egui sees them, so this handles them only without native chrome.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        // ⇧⌘S comes before ⌘S, which would otherwise match it too.
        let bindings = [
            (SAVE_AS, ChromeAction::SaveAs),
            (SAVE, ChromeAction::Save),
            (OPEN, ChromeAction::OpenTriggers),
            (NEW_TRIGGER, ChromeAction::NewTrigger),
            (TOGGLE_ONLINE, ChromeAction::ToggleOnline),
            (CYCLE_VIEW, ChromeAction::CycleView),
            (preferences::OPEN_SETTINGS, ChromeAction::ShowSettings),
        ];
        let actions: Vec<ChromeAction> = ctx.input_mut(|i| {
            bindings
                .iter()
                .filter(|(shortcut, _)| i.consume_shortcut(shortcut))
                .map(|(_, action)| *action)
                .collect()
        });
        for action in actions {
            self.perform(ctx, action);
        }
    }

    // ------------------------------------------------------------------ toolbar

    /// The bar across the top, merged with the title bar on macOS (the traffic
    /// lights sit at its left). Drag its background to move the window.
    fn toolbar(&mut self, ctx: &egui::Context) {
        let left_inset = if cfg!(target_os = "macos") { 78 } else { 10 };
        let frame = self
            .chrome_frame(pal::BG_BAR.get(), pal::SEPARATOR_STRONG.get())
            .inner_margin(Margin {
                left: left_inset,
                right: 10,
                top: 4,
                bottom: 4,
            });
        egui::TopBottomPanel::top("toolbar").frame(frame).exact_height(TOOLBAR_HEIGHT).show(ctx, |ui| {
            let bar = ui.max_rect().expand2(vec2(f32::from(left_inset), 4.0));
            // Added first so every control drawn after it takes precedence.
            let background = ui.interact(bar, ui.id().with("toolbar-drag"), Sense::click_and_drag());
            if background.drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            if background.double_clicked() {
                let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
            }
            self.toolbar_title(ui, bar);
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                widgets::pill_group(ui, |ui| self.app_menus(ui));
                widgets::pill_group(ui, |ui| self.view_menu(ui));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.connection_button(ui);
                    let link = self.app.carabiner.state();
                    if link.connected {
                        let text = format!("LINK {:.1} · {} peer{}", link.link_bpm, link.link_peers, if link.link_peers == 1 { "" } else { "s" });
                        if widgets::state_pill(ui, &text, pal::SYNC, true, true).on_hover_text("Connected to Ableton Link through Carabiner").clicked() {
                            self.page = Page::Link;
                        }
                    }
                    if self.app.simulator.is_simulating() {
                        widgets::state_pill(ui, "SIMULATING", pal::WARN.get(), true, false).on_hover_text("Virtual decks are generating player status");
                        #[cfg(feature = "dvs")]
                        if self.app.dvs.is_enabled() {
                            widgets::state_pill(ui, "DVS", pal::PLAY, true, false).on_hover_text("DVS / Performance mode: this computer plays the audio; scrub the waveform to needle-search");
                        }
                    }
                });
            });
        });
    }

    /// The app mark, name and open document centered in the toolbar, as djay
    /// centers its title.
    fn toolbar_title(&mut self, ui: &mut egui::Ui, bar: egui::Rect) {
        let path = self.app.settings_path.read().clone();
        let prefs = crate::config::default_preferences_path();
        let (name, tip) = match &path {
            Some(p) if *p != prefs => (
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                p.display().to_string(),
            ),
            _ => (
                "Preferences".to_string(),
                format!(
                    "Working configuration, saved automatically on quit to {}",
                    prefs.display()
                ),
            ),
        };
        let painter = ui.painter();
        let title = painter.layout_no_wrap(
            "Beat Link Trigger".into(),
            theme::display_font(13.0),
            pal::TEXT.get(),
        );
        let doc = painter.layout_no_wrap(
            format!("  —  {name}"),
            theme::display_font(12.0),
            pal::TEXT_FAINT.get(),
        );
        let width = 26.0 + title.size().x + doc.size().x;
        let left = bar.center().x - width / 2.0;
        let logo =
            egui::Rect::from_center_size(egui::pos2(left + 9.0, bar.center().y), vec2(18.0, 18.0));
        paint_logo(painter, logo);
        let text_left = logo.right() + 8.0;
        let area =
            egui::Rect::from_min_size(egui::pos2(left, bar.top()), vec2(width, bar.height()));
        let (title_w, doc_h) = (title.size().x, doc.size().y);
        painter.galley(
            egui::pos2(text_left, bar.center().y - title.size().y / 2.0),
            title,
            pal::TEXT.get(),
        );
        painter.galley(
            egui::pos2(text_left + title_w, bar.center().y - doc_h / 2.0),
            doc,
            pal::TEXT_FAINT.get(),
        );
        ui.interact(area, ui.id().with("toolbar-title"), Sense::hover())
            .on_hover_text(tip);
    }

    /// djay's view chooser: how much room the decks take, plus deck actions.
    fn view_menu(&mut self, ui: &mut egui::Ui) {
        let label = match self.deck_view {
            DeckView::Waveforms => "Waveforms",
            DeckView::Decks => "Decks",
            DeckView::Hidden => "Library",
        };
        egui::menu::menu_custom_button(ui, egui::Button::new(format!("{label}  ▾")), |ui| {
            ui.set_min_width(240.0);
            let cycle = ui.ctx().format_shortcut(&CYCLE_VIEW);
            for (view, text, hint) in [
                (DeckView::Waveforms, "Waveforms", "Decks with scrolling waveforms"),
                (DeckView::Decks, "Decks", "Just the deck headers"),
                (DeckView::Hidden, "Library", "Hide the decks; the library fills the window"),
            ] {
                let mark = if self.deck_view == view { "✓" } else { " " };
                if ui.add(egui::Button::new(format!("{mark}  {text}")).shortcut_text(if self.deck_view == view { cycle.clone() } else { String::new() })).on_hover_text(hint).clicked() {
                    self.perform(&ui.ctx().clone(), ChromeAction::ShowView(view));
                    ui.close_menu();
                }
            }
            ui.separator();
            let mark = if self.cdj_screen.open { "✓" } else { " " };
            let screens = ui.ctx().format_shortcut(&cdj_screen::TOGGLE_SCREENS);
            if ui.add(egui::Button::new(format!("{mark}  CDJ Screens")).shortcut_text(screens)).on_hover_text("A window with every player's screen, rebuilt from what it reports, and remote controls; it can go full screen").clicked() {
                self.perform(&ui.ctx().clone(), ChromeAction::ToggleCdjScreens);
                ui.close_menu();
            }
            if ui.button("+  Add Virtual Deck").on_hover_text("A simulated player you can play, seek and pitch, to test triggers and shows without hardware").clicked() {
                self.perform(&ui.ctx().clone(), ChromeAction::AddVirtualDeck);
                ui.close_menu();
            }
            ui.separator();
            ui.menu_button("Appearance", |ui| {
                let current = self.app.settings.read().appearance;
                for appearance in crate::config::Appearance::ALL {
                    let mark = if appearance == current { "✓" } else { " " };
                    if ui.button(format!("{mark}  {}", appearance.label())).clicked() {
                        self.perform(&ui.ctx().clone(), ChromeAction::SetAppearance(appearance));
                        ui.close_menu();
                    }
                }
            })
            .response
            .on_hover_text("Light or dark; System follows the computer's setting");
        })
        .response
        .on_hover_text("Choose how much room the decks take");
    }

    fn app_menus(&mut self, ui: &mut egui::Ui) {
        let shortcut = |ui: &egui::Ui, s: &KeyboardShortcut| ui.ctx().format_shortcut(s);
        ui.menu_button("File", |ui| {
            ui.set_min_width(230.0);
            let mut chosen = None;
            if ui
                .add(egui::Button::new("New Trigger").shortcut_text(shortcut(ui, &NEW_TRIGGER)))
                .clicked()
            {
                chosen = Some(ChromeAction::NewTrigger);
            }
            if ui
                .add(egui::Button::new("Open Triggers…").shortcut_text(shortcut(ui, &OPEN)))
                .on_hover_text(".bltj, or a .blt file from the Java version")
                .clicked()
            {
                chosen = Some(ChromeAction::OpenTriggers);
            }
            if ui
                .add(egui::Button::new("Save").shortcut_text(shortcut(ui, &SAVE)))
                .clicked()
            {
                chosen = Some(ChromeAction::Save);
            }
            if ui
                .add(egui::Button::new("Save As…").shortcut_text(shortcut(ui, &SAVE_AS)))
                .clicked()
            {
                chosen = Some(ChromeAction::SaveAs);
            }
            ui.separator();
            if ui.button("New Show…").clicked() {
                chosen = Some(ChromeAction::NewShow);
            }
            if ui
                .button("Open Show…")
                .on_hover_text(".blsj, or a .bls file from the Java version")
                .clicked()
            {
                chosen = Some(ChromeAction::OpenShow);
            }
            ui.separator();
            if ui.button("Write Expression Report…").clicked() {
                chosen = Some(ChromeAction::WriteReport);
            }
            if ui.button("Clear All Triggers…").clicked() {
                chosen = Some(ChromeAction::ClearTriggers);
            }
            ui.separator();
            if ui
                .add(
                    egui::Button::new("Settings…")
                        .shortcut_text(shortcut(ui, &preferences::OPEN_SETTINGS)),
                )
                .clicked()
            {
                chosen = Some(ChromeAction::ShowSettings);
            }
            ui.separator();
            if ui.button("Quit").clicked() {
                chosen = Some(ChromeAction::Quit);
            }
            if let Some(action) = chosen {
                // Closed first: the file dialogs some of these open are modal.
                ui.close_menu();
                self.perform(&ui.ctx().clone(), action);
            }
        });
        ui.menu_button("Help", |ui| {
            ui.set_min_width(220.0);
            let mut chosen = None;
            if ui.button("About Beat Link Trigger").clicked() {
                chosen = Some(ChromeAction::About);
            }
            if ui.button("Expression Language Reference").clicked() {
                chosen = Some(ChromeAction::ExpressionReference);
            }
            if ui.button("Keyboard Shortcuts").clicked() {
                chosen = Some(ChromeAction::KeyboardShortcuts);
            }
            ui.separator();
            ui.hyperlink_to("User Guide (Java version)", actions::USER_GUIDE);
            if let Some(action) = chosen {
                ui.close_menu();
                self.perform(&ui.ctx().clone(), action);
            }
        });
    }

    fn connection_button(&mut self, ui: &mut egui::Ui) {
        let state = self.app.online_state();
        let (color, led, text) = match state {
            OnlineState::Online => {
                let vcdj = &self.app.link.virtual_cdj;
                (
                    pal::OK,
                    Led::Lit,
                    format!("Online · #{}", vcdj.device_number()),
                )
            }
            OnlineState::Connecting => (pal::WARN, Led::Armed, "Connecting…".to_string()),
            OnlineState::Failed => (pal::ERR, Led::Lit, "Not connected".to_string()),
            OnlineState::Offline => (pal::TEXT_FAINT, Led::Off, "Offline".to_string()),
        };
        let galley = ui.painter().layout_no_wrap(
            text,
            theme::display_font(12.5),
            if state == OnlineState::Offline {
                pal::TEXT_DIM.get()
            } else {
                pal::TEXT.get()
            },
        );
        let size = vec2(galley.size().x + 36.0, 24.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let fill = if response.hovered() {
            pal::CHROME_CONTROL_HOVER
        } else {
            pal::CHROME_CONTROL
        };
        ui.painter().rect_filled(rect, CornerRadius::same(12), fill);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(12),
            Stroke::new(1.0_f32, pal::CHROME_EDGE),
            egui::StrokeKind::Inside,
        );
        widgets::paint_led(
            ui.painter(),
            rect.left_center() + vec2(14.0, 0.0),
            4.0,
            *color,
            led,
        );
        ui.painter().galley(
            rect.left_center() + vec2(26.0, -galley.size().y / 2.0),
            galley,
            pal::TEXT.get(),
        );
        let popup = ui.make_persistent_id("connection-popup");
        if response.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup));
        }
        egui::popup_below_widget(
            ui,
            popup,
            &response,
            egui::PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.set_width(300.0);
                self.connection_popover(ui);
            },
        );
        // Right-to-left layout: this lands just left of the status pill.
        let shortcut = ui.ctx().format_shortcut(&TOGGLE_ONLINE);
        match state {
            OnlineState::Failed | OnlineState::Offline => {
                let label = if state == OnlineState::Failed {
                    "Reconnect"
                } else {
                    "Go Online"
                };
                let button =
                    egui::Button::new(RichText::new(label).size(12.5).color(Color32::WHITE))
                        .fill(pal::ACCENT)
                        .corner_radius(CornerRadius::same(12))
                        .min_size(vec2(0.0, 24.0));
                if ui
                    .add(button)
                    .on_hover_text(format!("Join the Pro DJ Link network ({shortcut})"))
                    .clicked()
                {
                    self.connect();
                }
            }
            OnlineState::Connecting | OnlineState::Online => {
                let label = if state == OnlineState::Connecting {
                    "Cancel"
                } else {
                    "Disconnect"
                };
                let button =
                    egui::Button::new(RichText::new(label).size(12.5).color(pal::TEXT_DIM))
                        .fill(pal::CHROME_CONTROL)
                        .stroke(Stroke::new(1.0_f32, pal::CHROME_EDGE))
                        .corner_radius(CornerRadius::same(12))
                        .min_size(vec2(0.0, 24.0));
                if ui
                    .add(button)
                    .on_hover_text(format!("Leave the Pro DJ Link network ({shortcut})"))
                    .clicked()
                {
                    self.disconnect();
                }
            }
        }
    }

    fn connection_popover(&mut self, ui: &mut egui::Ui) {
        let state = self.app.online_state();
        widgets::caption(ui, "Pro DJ Link network");
        match state {
            OnlineState::Online => {
                let vcdj = &self.app.link.virtual_cdj;
                ui.label(
                    RichText::new(format!(
                        "Online as {} #{}",
                        vcdj.device_name(),
                        vcdj.device_number()
                    ))
                    .size(15.0)
                    .color(pal::TEXT),
                );
                let mode = vcdj.mode();
                if mode.is_opus() {
                    ui.colored_label(
                        pal::WARN,
                        format!("Working with an Opus Quad in {} mode.", mode.description()),
                    );
                }
                let devices = self
                    .app
                    .devices()
                    .into_iter()
                    .filter(|d| d.name != "Simulated CDJ")
                    .count();
                widgets::hint(
                    ui,
                    format!(
                        "{devices} player{} visible on the network.",
                        if devices == 1 { "" } else { "s" }
                    ),
                );
            }
            OnlineState::Connecting => {
                ui.label(
                    RichText::new("Looking for DJ Link devices…")
                        .size(15.0)
                        .color(pal::WARN),
                );
                widgets::hint(
                    ui,
                    "Make sure this computer is on the same network as the players.",
                );
            }
            OnlineState::Failed => {
                ui.label(RichText::new("Couldn't connect").size(15.0).color(pal::ERR));
                if let Some(problem) = self.app.connection_problem() {
                    widgets::hint(ui, problem);
                }
                widgets::hint(ui, "Check that the players are on and on the same network as this computer, then reconnect.");
            }
            OnlineState::Offline => {
                ui.label(RichText::new("Offline").size(15.0).color(pal::TEXT));
                widgets::hint(
                    ui,
                    "Go online to watch real CDJs, or add a virtual deck to experiment.",
                );
            }
        }
        ui.add_space(8.0);
        let shortcut = ui.ctx().format_shortcut(&TOGGLE_ONLINE);
        let clicked = match state {
            OnlineState::Failed => {
                widgets::primary_button(ui, format!("Reconnect   {shortcut}")).clicked()
            }
            OnlineState::Offline => {
                widgets::primary_button(ui, format!("Go Online   {shortcut}")).clicked()
            }
            OnlineState::Connecting => ui
                .add(egui::Button::new(format!("Cancel   {shortcut}")).min_size(vec2(0.0, 26.0)))
                .clicked(),
            OnlineState::Online => {
                widgets::danger_button(ui, format!("Disconnect   {shortcut}")).clicked()
            }
        };
        if clicked {
            self.toggle_online();
            ui.memory_mut(|m| m.close_popup());
        }
        if let Some(note) = self.app.player_number_note() {
            ui.add_space(8.0);
            ui.separator();
            widgets::hint(ui, note);
        }
    }

    // ------------------------------------------------------------------ library

    fn sidebar(&mut self, ctx: &egui::Context) {
        let frame = self
            .chrome_frame(pal::BG_SIDEBAR.get(), pal::SEPARATOR.get())
            .inner_margin(Margin {
                left: 8,
                right: 8,
                top: 10,
                bottom: 8,
            });
        egui::SidePanel::left("sidebar")
            .frame(frame)
            .default_width(212.0)
            .width_range(180.0..=360.0)
            .resizable(true)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let views = self.app.triggers.views();
                    let tripped = views.iter().filter(|v| v.tripped).count();
                    let trigger_errors = views.iter().any(|v| !v.errors.is_empty());

                    self.sidebar_group(ui, "rekordbox", None);
                    let status = if self.collection.has_error() {
                        SideStatus::Alert("!".into())
                    } else {
                        self.collection
                            .track_count()
                            .map(SideStatus::Count)
                            .unwrap_or(SideStatus::None)
                    };
                    self.sidebar_item(ui, Page::Rekordbox, Icon::Collection, "Collection", status);
                    let media = match self.media.media_count() {
                        0 => SideStatus::None,
                        n => SideStatus::Count(n),
                    };
                    self.sidebar_item(ui, Page::Media, Icon::Player, "Player Media", media);

                    ui.add_space(10.0);
                    self.sidebar_group(ui, "Automation", None);
                    let own = views
                        .iter()
                        .filter(|v| !crate::features::is_feature(&v.config))
                        .count();
                    let features_on = views
                        .iter()
                        .filter(|v| {
                            crate::features::is_feature(&v.config) && crate::rules::is_on(&v.config)
                        })
                        .count();
                    let status = if trigger_errors {
                        SideStatus::Alert("!".into())
                    } else if tripped > 0 {
                        SideStatus::Led(pal::OK.get())
                    } else if features_on + own > 0 {
                        SideStatus::Count(features_on + own)
                    } else {
                        SideStatus::None
                    };
                    self.sidebar_item(ui, Page::Triggers, Icon::Bolt, "Triggers", status);
                    let global_errors = !self.app.triggers.global_errors.read().is_empty();
                    let globals_set = crate::expressions::GLOBAL_EXPRESSIONS
                        .iter()
                        .filter(|(k, _, _)| {
                            !self
                                .app
                                .settings
                                .read()
                                .global_expression(k)
                                .trim()
                                .is_empty()
                        })
                        .count();
                    let status = if global_errors {
                        SideStatus::Alert("!".into())
                    } else if globals_set > 0 {
                        SideStatus::Count(globals_set)
                    } else {
                        SideStatus::None
                    };
                    self.sidebar_item(
                        ui,
                        Page::GlobalExpressions,
                        Icon::Function,
                        "Shared Code",
                        status,
                    );

                    ui.add_space(10.0);
                    let mut add_show = false;
                    let mut open_show = false;
                    self.sidebar_group(
                        ui,
                        "Shows",
                        Some(&mut |ui: &mut egui::Ui| {
                            icons::menu(ui, Icon::Plus, "New or open a show", |ui| {
                                if ui.button("New Show…").clicked() {
                                    add_show = true;
                                    ui.close_menu();
                                }
                                if ui.button("Open Show…").clicked() {
                                    open_show = true;
                                    ui.close_menu();
                                }
                            });
                        }),
                    );
                    let shows = self.app.shows.read().clone();
                    for (i, runner) in shows.iter().enumerate() {
                        let live = runner
                            .player_states()
                            .values()
                            .any(|s| s.playing && s.enabled);
                        let dirty = self.shows.is_dirty(runner);
                        let status = if dirty {
                            SideStatus::Text("edited".into())
                        } else if live {
                            SideStatus::Led(pal::PLAY)
                        } else {
                            SideStatus::Count(runner.show.read().tracks.len())
                        };
                        self.sidebar_item(ui, Page::Show(i), Icon::Show, &runner.title(), status);
                    }
                    if shows.is_empty() {
                        ui.horizontal(|ui| {
                            ui.add_space(26.0);
                            if ui
                                .add(
                                    egui::Label::new(
                                        RichText::new("Open or create a show…")
                                            .size(12.0)
                                            .color(pal::TEXT_FAINT),
                                    )
                                    .sense(Sense::click()),
                                )
                                .clicked()
                            {
                                open_show = true;
                            }
                        });
                    }
                    if add_show {
                        self.new_show();
                    }
                    if open_show {
                        self.open_show();
                    }

                    ui.add_space(10.0);
                    self.sidebar_group(ui, "Sync & Outputs", None);
                    let link = if self.app.carabiner.is_connected() {
                        SideStatus::Led(pal::SYNC)
                    } else {
                        SideStatus::None
                    };
                    self.sidebar_item(ui, Page::Link, Icon::Link, "Ableton Link", link);
                    let overlay = if self.app.overlay_port().is_some() {
                        SideStatus::Led(pal::OK.get())
                    } else {
                        SideStatus::None
                    };
                    self.sidebar_item(ui, Page::Overlay, Icon::Overlay, "OBS Overlay", overlay);
                    let playlist = if self.app.playlist_file().is_some() {
                        SideStatus::Led(pal::ON_AIR)
                    } else {
                        SideStatus::None
                    };
                    self.sidebar_item(
                        ui,
                        Page::Playlist,
                        Icon::Playlist,
                        "Playlist Writer",
                        playlist,
                    );
                    let recording = if self.app.recorder.is_recording() {
                        SideStatus::Led(pal::ON_AIR)
                    } else {
                        SideStatus::None
                    };
                    self.sidebar_item(ui, Page::Recorder, Icon::Record, "Set Recorder", recording);

                    ui.add_space(10.0);
                    self.sidebar_group(ui, "Players", None);
                    self.sidebar_item(
                        ui,
                        Page::Remote,
                        Icon::Remote,
                        "Player Remote",
                        SideStatus::None,
                    );
                    let attached = self.app.archives().attached().len();
                    let opus = self
                        .app
                        .compatibility_mode()
                        .map(|m| m.is_opus())
                        .unwrap_or(false);
                    let archives = if opus && attached == 0 {
                        SideStatus::Alert("!".into())
                    } else if attached > 0 {
                        SideStatus::Text(format!("{attached}/3"))
                    } else {
                        SideStatus::None
                    };
                    self.sidebar_item(
                        ui,
                        Page::Archives,
                        Icon::Archive,
                        "Opus Quad Archives",
                        archives,
                    );
                    let mixer = if matches!(
                        self.app.mixer.connection(),
                        crate::mixer::Connection::Connected { .. }
                    ) {
                        SideStatus::Led(pal::OK.get())
                    } else {
                        SideStatus::None
                    };
                    self.sidebar_item(ui, Page::Mixer, Icon::Mixer, "Mixer", mixer);

                    ui.add_space(10.0);
                    self.sidebar_group(ui, "Monitor", None);
                    self.sidebar_item(
                        ui,
                        Page::Monitor,
                        Icon::Midi,
                        "MIDI & OSC",
                        SideStatus::None,
                    );
                    let unseen = self.monitor.unseen_problems();
                    let logs = if unseen > 0 {
                        SideStatus::Alert(unseen.min(999).to_string())
                    } else {
                        SideStatus::None
                    };
                    self.sidebar_item(ui, Page::Logs, Icon::Logs, "Logs", logs);
                });
            });
    }

    fn sidebar_group(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        extra: Option<&mut dyn FnMut(&mut egui::Ui)>,
    ) {
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            widgets::caption(ui, title);
            if let Some(extra) = extra {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    extra(ui)
                });
            }
        });
        ui.add_space(2.0);
    }

    fn sidebar_item(
        &mut self,
        ui: &mut egui::Ui,
        page: Page,
        icon: Icon,
        label: &str,
        status: SideStatus,
    ) {
        let selected = self.page == page;
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
        let painter = ui.painter();
        if selected {
            painter.rect_filled(
                rect,
                CornerRadius::same(theme::R_MED),
                pal::CHROME_CONTROL_ACTIVE,
            );
        } else if response.hovered() {
            painter.rect_filled(
                rect,
                CornerRadius::same(theme::R_MED),
                pal::CHROME_CONTROL_HOVER,
            );
        }
        let icon_color = if selected { pal::ACCENT } else { pal::TEXT_DIM };
        icons::paint(
            painter,
            egui::Rect::from_center_size(rect.left_center() + vec2(16.0, 0.0), vec2(15.0, 15.0)),
            icon,
            *icon_color,
        );
        let max_label = rect.width() - 80.0;
        let galley = painter.layout(
            label.to_string(),
            theme::display_font(13.0),
            if selected {
                pal::TEXT.get()
            } else {
                pal::TEXT_DIM.get()
            },
            max_label,
        );
        let galley = if galley.rows.len() > 1 {
            painter.layout_no_wrap(
                truncate(label, 22),
                theme::display_font(13.0),
                pal::TEXT_DIM.get(),
            )
        } else {
            galley
        };
        painter.galley(
            rect.left_center() + vec2(32.0, -galley.size().y / 2.0),
            galley,
            pal::TEXT.get(),
        );
        let right = rect.right_center() - vec2(10.0, 0.0);
        match status {
            SideStatus::None => {}
            SideStatus::Count(n) => {
                painter.text(
                    right,
                    egui::Align2::RIGHT_CENTER,
                    n.to_string(),
                    theme::display_font(11.5),
                    pal::TEXT_FAINT.get(),
                );
            }
            SideStatus::Text(t) => {
                painter.text(
                    right,
                    egui::Align2::RIGHT_CENTER,
                    t,
                    theme::display_font(11.0),
                    pal::TEXT_FAINT.get(),
                );
            }
            SideStatus::Led(color) => {
                widgets::paint_led(painter, right - vec2(3.0, 0.0), 3.5, color, Led::Lit)
            }
            SideStatus::Alert(t) => {
                let g = painter.layout_no_wrap(t, theme::display_font(10.5), Color32::WHITE);
                let r = egui::Rect::from_center_size(
                    right - vec2((g.size().x + 10.0) / 2.0, 0.0),
                    vec2((g.size().x + 10.0).max(18.0), 16.0),
                );
                painter.rect_filled(r, CornerRadius::same(8), pal::ERR);
                painter.galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
            }
        }
        if response.clicked() {
            self.page = page;
            if page == Page::Logs {
                self.monitor.mark_seen();
            }
        }
    }

    fn library(&mut self, ctx: &egui::Context) {
        let frame = Frame::new()
            .fill(pal::BG_LIBRARY.get())
            .inner_margin(Margin::symmetric(20, 16));
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            if let Page::Show(i) = self.page {
                if i >= self.app.shows.read().len() {
                    self.page = Page::Triggers;
                }
            }
            match self.page {
                Page::Triggers => self.triggers_page(ui),
                Page::GlobalExpressions => self.globals_page(ui),
                Page::Show(i) => self.show_page(ui, i),
                Page::Link => self.link_page(ui),
                Page::Overlay => self.overlay_page(ui),
                Page::Playlist => self.playlist_page(ui),
                Page::Recorder => self.recorder_page(ui),
                Page::Remote => self.remote_page(ui),
                Page::Archives => self.archives_page(ui),
                Page::Mixer => self.mixer_page(ui),
                Page::Monitor => self.midi_page(ui),
                Page::Logs => self.logs_page(ui),
                Page::Rekordbox => self.collection.show(ui),
                Page::Media => self.media.show(ui),
            }
        });
    }

    fn footer(&mut self, ctx: &egui::Context) {
        let frame = self
            .chrome_frame(pal::BG_SIDEBAR.get(), pal::SEPARATOR.get())
            .inner_margin(Margin::symmetric(12, 4));
        egui::TopBottomPanel::bottom("footer")
            .frame(frame)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let devices = self.app.devices();
                    let playing = devices
                        .iter()
                        .filter(|d| d.status.as_ref().map(|s| s.is_playing()).unwrap_or(false))
                        .count();
                    widgets::hint(
                        ui,
                        format!(
                            "{} deck{} · {playing} playing",
                            devices.len(),
                            if devices.len() == 1 { "" } else { "s" }
                        ),
                    );
                    if let Some(m) = self.app.master() {
                        ui.label(
                            RichText::new(format!("Tempo master: Player {m}"))
                                .size(11.5)
                                .color(theme::deck_color(m)),
                        );
                    }
                    let views = self.app.triggers.views();
                    let features_on = views
                        .iter()
                        .filter(|v| {
                            crate::features::is_feature(&v.config) && crate::rules::is_on(&v.config)
                        })
                        .count();
                    let own_on = views
                        .iter()
                        .filter(|v| {
                            !crate::features::is_feature(&v.config)
                                && crate::rules::is_on(&v.config)
                        })
                        .count();
                    let going = views.iter().filter(|v| v.tripped).count();
                    let label = match (features_on, own_on, going) {
                        (0, 0, _) => "No automation on".into(),
                        (f, 0, 0) => format!("{f} feature{} on", if f == 1 { "" } else { "s" }),
                        (0, o, 0) => format!("{o} trigger{} on", if o == 1 { "" } else { "s" }),
                        (f, o, 0) => format!(
                            "{f} feature{} · {o} trigger{} on",
                            if f == 1 { "" } else { "s" },
                            if o == 1 { "" } else { "s" }
                        ),
                        (f, o, g) => format!(
                            "{g} going · {f} feature{} · {o} own",
                            if f == 1 { "" } else { "s" }
                        ),
                    };
                    widgets::hint(ui, label);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        widgets::hint(ui, format!("Beat Link Trigger {}", crate::VERSION));
                    });
                });
            });
    }

    /// Housekeeping done once per frame.
    fn tick(&mut self, ctx: &egui::Context) {
        if !self.themed {
            theme::install(ctx);
            self.themed = true;
        }
        let appearance = self.app.settings.read().appearance;
        let light = theme::sync(ctx, appearance);
        if self.appearance != Some((appearance, light)) {
            self.appearance = Some((appearance, light));
            #[cfg(target_os = "macos")]
            appkit::set_appearance(appearance);
            glass::set_tint(pal::GLASS_TINT.pick(light));
        }
        if self.last_midi_scan.elapsed() > Duration::from_secs(5) {
            self.refresh_midi_outputs();
        }
        self.shows.collect_events(&self.app);
        self.monitor.update_counts();
    }
}

/// What a sidebar row shows on its right edge.
enum SideStatus {
    None,
    Count(usize),
    Text(String),
    Led(Color32),
    Alert(String),
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max - 1).collect::<String>())
    }
}

/// The application mark: a tiny waveform in the deck colors.
fn paint_logo(painter: &egui::Painter, rect: egui::Rect) {
    painter.rect_filled(rect, CornerRadius::same(5), pal::BG_DECKS);
    let heights = [0.35, 0.7, 0.5, 0.9, 0.55, 0.3];
    let step = (rect.width() - 6.0) / (heights.len() - 1) as f32;
    for (i, h) in heights.iter().enumerate() {
        let x = rect.left() + 3.0 + i as f32 * step;
        let half = rect.height() * 0.36 * h;
        let color = if i < 3 { pal::DECKS[0] } else { pal::DECKS[1] };
        painter.line_segment(
            [
                egui::pos2(x, rect.center().y - half),
                egui::pos2(x, rect.center().y + half),
            ],
            Stroke::new(1.6_f32, color),
        );
    }
}

impl eframe::App for Gui {
    /// What shows wherever egui paints nothing: the glass, when it is installed.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if self.glass {
            Color32::TRANSPARENT.to_normalized_gamma_f32()
        } else {
            visuals.panel_fill.to_normalized_gamma_f32()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.fit_window_to_screen(ctx);
        self.tick(ctx);
        // Before shortcuts(), whose ⌘D would otherwise also take the screens' ⌘⇧D.
        self.cdj_screens(ctx);
        self.shortcuts(ctx);
        if !self.native_chrome(ctx) {
            self.toolbar(ctx);
        }
        self.footer(ctx);
        let any_playing = if self.deck_view != DeckView::Hidden {
            self.decks_panel(ctx)
        } else {
            false
        };
        self.sidebar(ctx);
        self.library(ctx);
        self.editor_window(ctx);
        self.preferences_window(ctx);
        self.guard_quit(ctx);
        self.dialogs_ui(ctx);
        if let Some(text) = self.pending_copy.take() {
            ctx.copy_text(text);
        }
        // Scroll the waveforms smoothly while anything plays; otherwise refresh
        // often enough for status changes.
        if any_playing && self.deck_view == DeckView::Waveforms {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(Duration::from_millis(if any_playing { 50 } else { 120 }));
        }
    }
}

/// Configure what is visible at startup.
pub fn configure_startup(
    gui: &mut Gui,
    settings: &Settings,
    show_status: bool,
    show_simulator: bool,
) {
    if show_status || show_simulator {
        gui.deck_view = DeckView::Waveforms;
    }
    if !settings.shows.is_empty()
        && settings
            .triggers
            .iter()
            .all(|t| t.comment.is_empty() && t.expressions.is_empty())
    {
        gui.page = Page::Show(0);
    }
}

/// Run the GUI until the window is closed.
pub fn run(app: Arc<App>, show_status: bool, show_simulator: bool) -> Result<(), String> {
    let options = glass::configure(eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(DEFAULT_WINDOW_SIZE)
            .with_min_inner_size(MIN_WINDOW_SIZE)
            .with_title("Beat Link Trigger")
            // On macOS the toolbar takes the place of the title bar, as in djay.
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false),
        centered: true,
        ..Default::default()
    });
    let settings = app.settings.read().clone();
    let mut gui = Gui::new(app);
    configure_startup(&mut gui, &settings, show_status, show_simulator);
    eframe::run_native(
        "Beat Link Trigger",
        options,
        Box::new(move |cc| {
            playhead::repaint_when_players_move(&gui.app, &cc.egui_ctx);
            // egui binds fonts at the start of a pass, so installing them here
            // (rather than in the first tick) has every family, `cdj` included,
            // ready before anything paints on frame 1.
            theme::install(&cc.egui_ctx);
            Ok(Box::new(Gui {
                glass: glass::install(cc, pal::GLASS_TINT.get()),
                native_chrome: native_chrome::install(cc),
                themed: true,
                ..gui
            }))
        }),
    )
    .map_err(|e| e.to_string())
}
