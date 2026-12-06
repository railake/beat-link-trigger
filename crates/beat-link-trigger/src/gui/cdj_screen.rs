//! The CDJ Screens window: each player's display rebuilt from what it reports over
//! Pro DJ Link and laid out like the player's own screen, with a strip of remote
//! controls under each one. It opens as its own native window so it can go full
//! screen on a second monitor.
//!
//! Only what players broadcast can appear here: the loaded track, its waveforms and
//! cues, position, tempo, and the play, sync, master and on-air states. A player's
//! menus and browser never go out over the network, so they can't be mirrored.

use super::cdj_display::{self, Counters, KnownSettings, Model, ModelLayout, Readout};
use super::playhead;
use super::theme::{self, pal};
use super::waveform::{self, ArtCache};
use super::widgets::{self, Segment};
use super::{Gui, Page};
use crate::app::OnlineState;
use crate::config::DisplayStyle;
use crate::overlay::DeviceInfo;
use crate::remote::{self, RemoteCommand};
use beat_link::data::WaveformStyle;
use beat_link::packets::CdjStatus;
use beat_link::player_settings::PlayerSettings;
use beat_link::TrackData;
use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, Frame, Key, KeyboardShortcut, Margin,
    Modifiers, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Opens and closes the window (from either window).
pub(super) const TOGGLE_SCREENS: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::SHIFT), Key::D);
const TOGGLE_FULLSCREEN: KeyboardShortcut =
    KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::CTRL), Key::F);
const VIEWPORT: &str = "cdj-screens";
/// The name virtual decks announce (see `App::devices`).
const VIRTUAL_NAME: &str = "Simulated CDJ";
const REMOTE_HEIGHT: f32 = 44.0;
/// Room above a screen for the model's name.
const BEZEL_LABEL: f32 = 16.0;
const GAP: f32 = 12.0;
/// How long a confirmation stays in the window's header.
const MESSAGE_TIME: Duration = Duration::from_secs(4);
const MIN_ZOOM: f32 = 1.0;
const MAX_ZOOM: f32 = 16.0;
/// The width-to-height ratio deck screens look best at.
const SCREEN_ASPECT: f32 = 1.6;
/// The players' housing around their screens.
const BEZEL: Color32 = Color32::from_rgb(0x14, 0x14, 0x16);
const BEZEL_EDGE: Color32 = Color32::from_rgb(0x2c, 0x2c, 0x30);
const BEZEL_TEXT: Color32 = Color32::from_rgb(0x8e, 0x8e, 0x94);

const ABOUT: &str = "Each screen is rebuilt from what the player reports over Pro DJ Link and laid out like its own display: a CDJ-3000's for 3000s and virtual decks, a CDJ-2000NXS2's for other players. Use Style under a screen to draw it as another model. Players never send their menus or browser; quantize, tempo range, play mode and auto-cue use the last My Settings sent from here, or the players' shipping defaults until then.\n\nKeys: 0 shows every deck, 1–6 one deck, ⌃⌘F full screen, Esc leaves full screen.";
const PLAY_HELP: &str = "Start playing, the same way a DJM's Fader Start does.";
const STOP_HELP: &str =
    "Stop playing, the same way closing the channel fader does with Fader Start on.";
const FADER_LIMIT: &str = "Fader Start only reaches players 1–4.";
const ON_AIR_HELP: &str = "Mark this channel on or off the air. A DJM mixer on the network keeps reporting its own faders and will take over again.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    All,
    Deck(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimeMode {
    Remaining,
    Elapsed,
}

struct SentSettings {
    preset: String,
    settings: PlayerSettings,
    at: Instant,
}

struct Message {
    at: Instant,
    text: String,
    error: bool,
}

/// What the CDJ Screens window remembers between frames.
pub struct CdjScreenState {
    pub open: bool,
    focus: Focus,
    time_mode: TimeMode,
    show_remote: bool,
    /// Seconds of audio visible either side of the playhead.
    zoom: f32,
    art: ArtCache,
    /// The last preset sent to each deck, since players can't report their settings.
    sent: BTreeMap<u8, SentSettings>,
    message: Option<Message>,
    /// The preset row on the Player Remote page.
    pub(super) presets: super::presets::PresetEditor,
}

impl Default for CdjScreenState {
    fn default() -> Self {
        CdjScreenState {
            open: false,
            focus: Focus::All,
            time_mode: TimeMode::Remaining,
            show_remote: true,
            zoom: 6.0,
            art: ArtCache::default(),
            sent: BTreeMap::new(),
            message: None,
            presets: super::presets::PresetEditor::default(),
        }
    }
}

impl CdjScreenState {
    /// Remember that a preset went to a deck, so its screen can say so and draw
    /// the settings that players never report (quantize, tempo range, …).
    pub fn note_settings_sent(&mut self, deck: u8, preset: &str, settings: PlayerSettings) {
        self.sent.insert(
            deck,
            SentSettings {
                preset: preset.to_string(),
                settings,
                at: Instant::now(),
            },
        );
    }

    /// Open the window showing just one deck.
    pub fn show_deck(&mut self, deck: u8) {
        self.open = true;
        self.focus = Focus::Deck(deck);
    }
}

/// One player's screen, gathered once per frame.
struct Screen {
    info: DeviceInfo,
    status: Arc<CdjStatus>,
    length_ms: Option<i64>,
    is_virtual: bool,
    /// Its beat in the bar and countdown to the next cue, at its drawn position.
    counters: Counters,
    /// The WAVEFORM COLOR chosen for this player number, if any.
    waveform_choice: Option<WaveformStyle>,
    /// The WAVEFORM COLOR it shows when none is chosen.
    waveform_auto: AutoStyle,
    /// The screen layout chosen for this player number, if any.
    display_choice: Option<DisplayStyle>,
    /// The layout its model would show when none is chosen.
    display_auto: DisplayStyle,
}

/// The WAVEFORM COLOR a player shows when none is chosen here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AutoStyle {
    pub style: WaveformStyle,
    /// Read from the settings of the media the player's track came from, rather
    /// than judged from its model.
    pub detected: bool,
}

impl AutoStyle {
    /// Where the style came from, for a tooltip.
    fn explain(self, model: &str) -> String {
        if self.detected {
            "Read from the WAVEFORM COLOR setting of the media this player's track came from"
                .to_string()
        } else {
            format!("What a {model} shows by default, until the media its track came from reports its WAVEFORM COLOR setting")
        }
    }
}

impl Screen {
    fn number(&self) -> u8 {
        self.info.number
    }
    fn color(&self) -> Color32 {
        theme::deck_color(self.info.number)
    }
    fn track(&self) -> Option<&Arc<TrackData>> {
        self.info.track.as_ref()
    }
    /// How this player colors its waveforms: the style chosen for it here, or else
    /// the one its track's media is set to, or else what its model suggests.
    fn waveform_style(&self) -> WaveformStyle {
        self.waveform_choice.unwrap_or(self.waveform_auto.style)
    }

    /// Which screen layout to draw: the one chosen here, or else what its model suggests.
    fn display_style(&self) -> DisplayStyle {
        self.display_choice.unwrap_or(self.display_auto)
    }
}

/// Something asked for while drawing, carried out afterwards.
enum ScreenAction {
    Remote(RemoteCommand),
    /// Choose a player's WAVEFORM COLOR, or `None` to judge it from the model again.
    SetWaveformStyle(u8, Option<WaveformStyle>),
    /// Choose a player's screen layout, or `None` to judge it from the model again.
    SetDisplayStyle(u8, Option<DisplayStyle>),
    SendSettings(u8, String, PlayerSettings),
    EditPresets(u8),
    LoadTrack(u8),
    GoOnline,
    AddVirtualDeck,
}

impl Gui {
    /// Draw the CDJ Screens window if it is open. Call once per frame.
    pub(super) fn cdj_screens(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_shortcut(&TOGGLE_SCREENS)) {
            self.cdj_screen.open = !self.cdj_screen.open;
        }
        if !self.cdj_screen.open {
            return;
        }
        let builder = egui::ViewportBuilder::default()
            .with_title("CDJ Screens")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([560.0, 360.0]);
        let mut actions = Vec::new();
        let mut any_playing = false;
        // Timed by the main window, which this one is drawn along with.
        let lead = playhead::lead(ctx);
        // Do not call theme::sync(Dark) here: changing ThemePreference mid-frame
        // forces AppKit to redraw the (transparent, Liquid Glass) root window
        // while winit is already in drawRect, which aborts with
        // panic_cannot_unwind. Pin the palette and style the window locally.
        let restore_light = theme::is_light();
        theme::pin_palette(false);
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of(VIEWPORT),
            builder,
            |ctx, class| {
                let screens = self.screens(ctx, lead);
                any_playing = screens.iter().any(|s| s.status.is_playing());
                if class == egui::ViewportClass::Embedded {
                    let mut open = true;
                    egui::Window::new("CDJ Screens")
                        .open(&mut open)
                        .default_size([960.0, 600.0])
                        .show(ctx, |ui| {
                            theme::style_cdj_screens(ui);
                            self.screens_ui(ui, &screens, false, &mut actions);
                        });
                    self.cdj_screen.open &= open;
                    return;
                }
                let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                self.screen_keys(ctx, &screens, fullscreen);
                let frame = Frame::new()
                    .fill(pal::BG_DECKS.dark)
                    .inner_margin(Margin::same(GAP as i8));
                egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                    theme::style_cdj_screens(ui);
                    self.screens_ui(ui, &screens, fullscreen, &mut actions);
                });
                if ctx.input(|i| i.viewport().close_requested()) {
                    self.cdj_screen.open = false;
                }
            },
        );
        theme::pin_palette(restore_light);
        self.apply_screen_actions(ctx, actions);
        // The window is drawn with the main one, so keep the main one painting.
        if any_playing {
            ctx.request_repaint();
        }
    }

    /// Every device that reports player status, real or virtual, placed where
    /// it will be `lead` from now, when the frame is on screen.
    fn screens(&self, ctx: &egui::Context, lead: Duration) -> Vec<Screen> {
        let settings = self.app.settings.read();
        let waveform_choices = settings.waveform_styles.clone();
        let display_choices = settings.display_styles.clone();
        drop(settings);
        self.app
            .devices()
            .into_iter()
            .filter_map(|mut info| {
                let status = info.status.clone()?;
                playhead::carry_forward(ctx, &self.app, &mut info, lead);
                let length_ms = info.track.as_deref().and_then(waveform::track_length_ms);
                let is_virtual = info.name == VIRTUAL_NAME;
                let waveform_choice = waveform_choices.get(&info.number).copied();
                let waveform_auto = self.auto_waveform_style(info.number, &info.name);
                let display_auto = DisplayStyle::for_player(&info.name, is_virtual);
                let display_choice = display_choices.get(&info.number).copied();
                let counters = Counters::of(info.track.as_deref(), info.position_ms, &status);
                Some(Screen {
                    info,
                    status,
                    length_ms,
                    is_virtual,
                    counters,
                    waveform_choice,
                    waveform_auto,
                    display_choice,
                    display_auto,
                })
            })
            .collect()
    }

    /// The WAVEFORM COLOR a player shows when none is chosen here: the one set on
    /// the media its track came from once that media has answered, or else what
    /// its model suggests. Asked every frame, as the answer comes after a load.
    pub(super) fn auto_waveform_style(&self, number: u8, model: &str) -> AutoStyle {
        match self.app.link.virtual_cdj.media_waveform_style(number) {
            Some(style) => AutoStyle {
                style,
                detected: true,
            },
            None => AutoStyle {
                style: waveform::player_style(model),
                detected: false,
            },
        }
    }

    /// The WAVEFORM COLOR a player shows: the style chosen for its number, or else
    /// [`Self::auto_waveform_style`]. Shared with the decks so both views agree.
    pub(super) fn waveform_style(&self, number: u8, model: &str) -> WaveformStyle {
        let chosen = self
            .app
            .settings
            .read()
            .waveform_styles
            .get(&number)
            .copied();
        chosen.unwrap_or_else(|| self.auto_waveform_style(number, model).style)
    }

    /// Choose the WAVEFORM COLOR for a player number, or with `None` go back to
    /// judging it from the model. Saved with the configuration.
    pub(super) fn set_waveform_style(&mut self, number: u8, style: Option<WaveformStyle>) {
        let mut settings = self.app.settings.write();
        match style {
            Some(style) => settings.waveform_styles.insert(number, style),
            None => settings.waveform_styles.remove(&number),
        };
    }

    /// Choose the screen layout for a player number, or with `None` go back to
    /// judging it from the model. Saved with the configuration.
    pub(super) fn set_display_style(&mut self, number: u8, style: Option<DisplayStyle>) {
        let mut settings = self.app.settings.write();
        match style {
            Some(style) => settings.display_styles.insert(number, style),
            None => settings.display_styles.remove(&number),
        };
    }

    fn screen_keys(&mut self, ctx: &egui::Context, screens: &[Screen], fullscreen: bool) {
        let numbers = [
            Key::Num0,
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
        ];
        // Read the keys first: the context can't be told anything while its input is locked.
        let (close, toggle_fullscreen, leave_fullscreen, digit) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&TOGGLE_SCREENS),
                i.consume_shortcut(&TOGGLE_FULLSCREEN),
                fullscreen && i.consume_key(Modifiers::NONE, Key::Escape),
                (0u8..)
                    .zip(numbers)
                    .find(|(_, key)| i.consume_key(Modifiers::NONE, *key))
                    .map(|(n, _)| n),
            )
        });
        if close {
            self.cdj_screen.open = false;
        }
        if toggle_fullscreen || leave_fullscreen {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                toggle_fullscreen && !fullscreen,
            ));
        }
        match digit {
            Some(0) => self.cdj_screen.focus = Focus::All,
            Some(n) if screens.iter().any(|s| s.number() == n) => {
                self.cdj_screen.focus = Focus::Deck(n)
            }
            _ => {}
        }
    }

    fn screens_ui(
        &mut self,
        ui: &mut Ui,
        screens: &[Screen],
        fullscreen: bool,
        actions: &mut Vec<ScreenAction>,
    ) {
        self.screens_header(ui, screens, fullscreen);
        ui.add_space(10.0);
        let visible: Vec<&Screen> = match self.cdj_screen.focus {
            Focus::Deck(n) if screens.iter().any(|s| s.number() == n) => {
                screens.iter().filter(|s| s.number() == n).collect()
            }
            _ => screens.iter().collect(),
        };
        if visible.is_empty() {
            self.screens_empty(ui, actions);
            return;
        }
        let presets: Vec<(String, PlayerSettings)> = self
            .app
            .settings
            .read()
            .player_presets
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // Shown on every screen, whichever decks are in view.
        let master = screens.iter().find(|s| s.status.is_tempo_master());
        let area = ui.available_rect_before_wrap();
        let (cols, rows) = grid_for(visible.len(), area.size(), GAP);
        let tile = vec2(
            (area.width() - GAP * (cols - 1) as f32) / cols as f32,
            (area.height() - GAP * (rows - 1) as f32) / rows as f32,
        );
        for (i, screen) in visible.iter().enumerate() {
            let (col, row) = (i % cols, i / cols);
            let rect = Rect::from_min_size(
                area.min + vec2(col as f32 * (tile.x + GAP), row as f32 * (tile.y + GAP)),
                tile,
            );
            self.screen_tile(ui, rect, screen, master, &presets, actions);
        }
        ui.allocate_rect(area, Sense::hover());
    }

    fn screens_header(&mut self, ui: &mut Ui, screens: &[Screen], fullscreen: bool) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("CDJ Screens")
                    .font(theme::display_font(15.0))
                    .color(pal::TEXT),
            );
            widgets::hint(ui, "What can be shown?").on_hover_text(ABOUT);
            ui.add_space(10.0);
            let labels: Vec<(Focus, String)> =
                std::iter::once((Focus::All, "All Decks".to_string()))
                    .chain(
                        screens
                            .iter()
                            .map(|s| (Focus::Deck(s.number()), format!("Deck {}", s.number()))),
                    )
                    .collect();
            let segments: Vec<Segment<'_, Focus>> = labels
                .iter()
                .map(|(focus, label)| match focus {
                    Focus::Deck(n) => {
                        Segment::new(*focus, label.as_str()).color(theme::deck_color(*n))
                    }
                    Focus::All => Segment::new(*focus, label.as_str()),
                })
                .collect();
            let mut focus = self.cdj_screen.focus;
            if widgets::segmented(ui, "screen-focus", &mut focus, &segments) {
                self.cdj_screen.focus = focus;
            }
            ui.add_space(8.0);
            let mut mode = self.cdj_screen.time_mode;
            let modes = [
                Segment::new(TimeMode::Remaining, "Remaining"),
                Segment::new(TimeMode::Elapsed, "Elapsed"),
            ];
            if widgets::segmented(ui, "screen-time", &mut mode, &modes) {
                self.cdj_screen.time_mode = mode;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if fullscreen {
                    "Exit Full Screen"
                } else {
                    "Full Screen"
                };
                if ui
                    .add(egui::Button::new(label).min_size(vec2(0.0, 24.0)))
                    .on_hover_text("⌃⌘F")
                    .clicked()
                {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
                }
                ui.add_space(6.0);
                widgets::toggle(ui, &mut self.cdj_screen.show_remote)
                    .on_hover_text("Show the remote controls under each screen");
                widgets::hint(ui, "Controls");
                ui.add_space(6.0);
                self.zoom_buttons(ui);
                self.header_message(ui);
            });
        });
    }

    fn zoom_buttons(&mut self, ui: &mut Ui) {
        if widgets::icon_button(ui, "+", "Zoom in").clicked() {
            self.cdj_screen.zoom = (self.cdj_screen.zoom / 1.5).max(MIN_ZOOM);
        }
        ui.label(
            RichText::new(format!("{:.0}s", self.cdj_screen.zoom * 2.0))
                .font(theme::mono_font(11.0))
                .color(pal::TEXT_FAINT),
        )
        .on_hover_text("Seconds of audio visible in each waveform");
        if widgets::icon_button(ui, "−", "Zoom out").clicked() {
            self.cdj_screen.zoom = (self.cdj_screen.zoom * 1.5).min(MAX_ZOOM);
        }
    }

    fn header_message(&mut self, ui: &mut Ui) {
        let Some(m) = &self.cdj_screen.message else {
            return;
        };
        if m.at.elapsed() > MESSAGE_TIME {
            self.cdj_screen.message = None;
            return;
        }
        ui.add_space(10.0);
        ui.label(RichText::new(&m.text).size(12.0).color(if m.error {
            pal::ERR
        } else {
            pal::TEXT_DIM
        }));
        ui.ctx().request_repaint_after(MESSAGE_TIME);
    }

    fn screens_empty(&mut self, ui: &mut Ui, actions: &mut Vec<ScreenAction>) {
        let offline = !self.app.is_online();
        let body = if offline {
            "Go online to see the CDJs on your network, or add a virtual deck to try this out without hardware."
        } else {
            "Waiting for players to report their status."
        };
        widgets::empty_state(ui, "🎛", "No players to show", body, |ui| {
            let state = self.app.online_state();
            if matches!(state, OnlineState::Offline | OnlineState::Failed) {
                let label = if state == OnlineState::Failed {
                    "Reconnect"
                } else {
                    "Go Online"
                };
                if widgets::primary_button(ui, label).clicked() {
                    actions.push(ScreenAction::GoOnline);
                }
            }
            if ui
                .add(egui::Button::new("＋ Add Virtual Deck").min_size(vec2(0.0, 26.0)))
                .clicked()
            {
                actions.push(ScreenAction::AddVirtualDeck);
            }
        });
    }

    /// One deck: its screen in the player's housing, and the remote strip under it.
    fn screen_tile(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        screen: &Screen,
        master: Option<&Screen>,
        presets: &[(String, PlayerSettings)],
        actions: &mut Vec<ScreenAction>,
    ) {
        let strip = if self.cdj_screen.show_remote {
            REMOTE_HEIGHT + 8.0
        } else {
            0.0
        };
        let model = screen.display_style();
        let (bezel, lcd) = housing(
            Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - strip)),
            model,
        );
        // The housing and its controls stay together, centred in the tile.
        let drop = vec2(
            0.0,
            (rect.top() + (rect.height() - bezel.height() - strip) / 2.0 - bezel.top()).max(0.0),
        );
        let (bezel, lcd) = (bezel.translate(drop), lcd.translate(drop));
        paint_bezel(ui, bezel, lcd, screen);
        if ui
            .interact(
                lcd,
                ui.id().with(("screen", screen.number())),
                Sense::click(),
            )
            .double_clicked()
        {
            self.cdj_screen.focus = if self.cdj_screen.focus == Focus::All {
                Focus::Deck(screen.number())
            } else {
                Focus::All
            };
        }

        let art = screen
            .track()
            .and_then(|t| self.cdj_screen.art.get(ui.ctx(), t));
        let known = KnownSettings::from_sent(
            self.cdj_screen
                .sent
                .get(&screen.number())
                .map(|s| &s.settings),
        );
        let readout = Readout {
            number: screen.number(),
            status: &screen.status,
            track: screen.track().map(|t| t.as_ref()),
            position_ms: screen.info.position_ms,
            length_ms: screen.length_ms,
            style: screen.waveform_style(),
            half_window_s: playhead::track_half_window(
                self.cdj_screen.zoom,
                beat_link::util::pitch_to_multiplier(screen.status.pitch),
            ),
            remaining: self.cdj_screen.time_mode == TimeMode::Remaining,
            art: art.as_ref(),
            counters: screen.counters.clone(),
            master: master.map(|m| (m.number(), m.counters.clone())),
            known,
            now: ui.input(|i| i.time),
        };
        let time = cdj_display::paint(&ui.painter_at(lcd), lcd, model, &readout);
        let toggle = ui.interact(time, ui.id().with(("time-mode", screen.number())), Sense::click()).on_hover_text("Click to switch between remaining and elapsed time, as touching it does on the player");
        if toggle.clicked() {
            self.cdj_screen.time_mode = match self.cdj_screen.time_mode {
                TimeMode::Remaining => TimeMode::Elapsed,
                TimeMode::Elapsed => TimeMode::Remaining,
            };
        }

        if self.cdj_screen.show_remote {
            let strip_rect = Rect::from_min_size(
                pos2(bezel.left(), bezel.bottom() + 8.0),
                vec2(bezel.width(), REMOTE_HEIGHT),
            );
            let mut strip_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(strip_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            self.remote_strip(&mut strip_ui, screen, presets, actions);
        }
    }

    /// The remote controls under a screen.
    fn remote_strip(
        &self,
        ui: &mut Ui,
        screen: &Screen,
        presets: &[(String, PlayerSettings)],
        actions: &mut Vec<ScreenAction>,
    ) {
        ui.spacing_mut().item_spacing.x = 8.0;
        let n = screen.number();
        let status = &screen.status;
        let playing = status.is_playing();
        let can_fader_start = screen.is_virtual || remote::FADER_START_DECKS.contains(&n);
        let transport = ui
            .add_enabled_ui(can_fader_start, |ui| {
                transport_button(ui, playing, screen.color())
            })
            .inner;
        let transport = transport
            .on_hover_text(if playing { STOP_HELP } else { PLAY_HELP })
            .on_disabled_hover_text(FADER_LIMIT);
        if transport.clicked() {
            actions.push(ScreenAction::Remote(if playing {
                RemoteCommand::Stop(n)
            } else {
                RemoteCommand::Play(n)
            }));
        }
        let on_air = status.is_on_air();
        if widgets::state_pill(ui, "ON AIR", pal::ON_AIR, on_air, true)
            .on_hover_text(ON_AIR_HELP)
            .clicked()
        {
            actions.push(ScreenAction::Remote(RemoteCommand::OnAir(n, !on_air)));
        }
        let synced = status.is_synced();
        if widgets::state_pill(ui, "SYNC", pal::SYNC, synced, true)
            .on_hover_text("Turn sync on or off")
            .clicked()
        {
            actions.push(ScreenAction::Remote(RemoteCommand::Sync(n, !synced)));
        }
        let master = status.is_tempo_master();
        let help = if master {
            "Already tempo master"
        } else {
            "Make this player tempo master"
        };
        if widgets::state_pill(ui, "MASTER", pal::MASTER, master, !master)
            .on_hover_text(help)
            .clicked()
        {
            actions.push(ScreenAction::Remote(RemoteCommand::MakeMaster(n)));
        }
        ui.separator();
        let style_label = format!("Style: {}", screen.display_style().label());
        ui.menu_button(style_label, |ui| {
            if let Some(choice) = display_style_menu(
                ui,
                screen.display_auto,
                &screen.info.name,
                screen.display_choice,
            ) {
                actions.push(ScreenAction::SetDisplayStyle(n, choice));
            }
        })
        .response
        .on_hover_text(DISPLAY_HELP);
        let label = format!("Waveform: {}", screen.waveform_style().label());
        ui.menu_button(label, |ui| {
            if let Some(choice) = waveform_style_menu(
                ui,
                screen.waveform_auto,
                &screen.info.name,
                screen.waveform_choice,
                screen.track().map(|t| t.as_ref()),
            ) {
                actions.push(ScreenAction::SetWaveformStyle(n, choice));
            }
        })
        .response
        .on_hover_text(WAVEFORM_HELP);
        if screen.is_virtual {
            widgets::hint(ui, "VIRTUAL");
            return;
        }
        ui.menu_button("My Settings", |ui| settings_menu(ui, n, presets, actions));
        if ui
            .button("Load Track…")
            .on_hover_text("Choose a track to load on this player")
            .clicked()
        {
            actions.push(ScreenAction::LoadTrack(n));
        }
        if let Some(sent) = self.cdj_screen.sent.get(&n) {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                widgets::hint(ui, format!("Sent “{}” {}", sent.preset, ago(sent.at.elapsed()))).on_hover_text("Players can't report their settings, so this is the last preset sent from here.");
            });
        }
    }

    fn apply_screen_actions(&mut self, ctx: &egui::Context, actions: Vec<ScreenAction>) {
        for action in actions {
            match action {
                ScreenAction::Remote(command) => {
                    let result = self.app.remote(&command);
                    self.report_screen_result(result);
                }
                ScreenAction::SetWaveformStyle(deck, style) => self.set_waveform_style(deck, style),
                ScreenAction::SetDisplayStyle(deck, style) => self.set_display_style(deck, style),
                ScreenAction::SendSettings(deck, preset, settings) => {
                    let result = self.app.remote(&RemoteCommand::SendSettings {
                        deck,
                        preset: preset.clone(),
                        settings: settings.clone(),
                    });
                    if result.is_ok() {
                        self.cdj_screen.note_settings_sent(deck, &preset, settings);
                    }
                    self.report_screen_result(result);
                }
                ScreenAction::EditPresets(deck) => {
                    self.players.settings_target = deck;
                    self.page = Page::Remote;
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
                }
                ScreenAction::LoadTrack(deck) => {
                    self.players.load_track.target = deck;
                    self.page = Page::Remote;
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
                }
                ScreenAction::GoOnline => self.connect(),
                ScreenAction::AddVirtualDeck => match self.app.simulator.add_player() {
                    Some(n) => {
                        let track = usize::from(n - 1) % crate::simulator::sample_tracks().len();
                        self.app.simulator.update(n, |p| p.track = Some(track));
                    }
                    None => {
                        self.report_screen_result(Err("All six virtual decks are in use.".into()))
                    }
                },
            }
        }
    }

    /// Show a command's outcome in this window (which may be full screen) and as a toast.
    fn report_screen_result(&mut self, result: Result<String, String>) {
        let (text, error) = match result {
            Ok(text) => (text, false),
            Err(text) => (text, true),
        };
        self.cdj_screen.message = Some(Message {
            at: Instant::now(),
            text: text.clone(),
            error,
        });
        if error {
            self.err(text);
        } else {
            self.info(text);
        }
    }
}

/// Why a player's WAVEFORM COLOR has to be chosen here.
const WAVEFORM_HELP: &str = "The WAVEFORM COLOR is read from the media this player's track came from; until it answers, it's judged from the model. If this player shows another style, choose it here.";
/// Why a player's screen layout can be chosen here.
const DISPLAY_HELP: &str = "Auto draws the screen the way this player's model does. Choose another style to preview a CDJ-3000 or CDJ-2000NXS2 layout on any deck.";

/// Whether a track's waveforms have been loaded in a style (otherwise the closest
/// style it has is drawn).
fn has_style(track: &TrackData, style: WaveformStyle) -> bool {
    track.preview_in(style).is_some_and(|p| p.style == style)
}

/// The WAVEFORM COLOR choices for a player: Auto (read from its track's media, or
/// judged from its model) or one style. Returns `Some` with the new choice when
/// one is clicked. Used by the CDJ Screens window and the decks' menus.
pub(super) fn waveform_style_menu(
    ui: &mut Ui,
    auto: AutoStyle,
    model: &str,
    chosen: Option<WaveformStyle>,
    track: Option<&TrackData>,
) -> Option<Option<WaveformStyle>> {
    ui.set_min_width(200.0);
    let mut choice = None;
    if ui
        .selectable_label(chosen.is_none(), format!("Auto ({})", auto.style.label()))
        .on_hover_text(auto.explain(model))
        .clicked()
    {
        choice = Some(None);
        ui.close_menu();
    }
    for style in WaveformStyle::ALL {
        let mut item = ui.selectable_label(chosen == Some(style), style.label());
        if track.is_some_and(|t| !has_style(t, style)) {
            item = item.on_hover_text(format!(
                "This track has no {} waveform yet, so the closest style is drawn.",
                style.label()
            ));
        }
        if item.clicked() {
            choice = Some(Some(style));
            ui.close_menu();
        }
    }
    choice
}

/// The screen-layout choices for a player: Auto (from its model) or a layout.
/// Returns `Some` with the new choice when one is clicked.
fn display_style_menu(
    ui: &mut Ui,
    auto: DisplayStyle,
    model: &str,
    chosen: Option<DisplayStyle>,
) -> Option<Option<DisplayStyle>> {
    ui.set_min_width(220.0);
    let mut choice = None;
    let tip = if model.is_empty() {
        format!("What a {} shows", auto.label())
    } else {
        format!("What a {model} shows")
    };
    if ui
        .selectable_label(chosen.is_none(), format!("Auto ({})", auto.label()))
        .on_hover_text(tip)
        .clicked()
    {
        choice = Some(None);
        ui.close_menu();
    }
    for style in DisplayStyle::ALL {
        if ui
            .selectable_label(chosen == Some(style), style.label())
            .clicked()
        {
            choice = Some(Some(style));
            ui.close_menu();
        }
    }
    choice
}

fn settings_menu(
    ui: &mut Ui,
    deck: u8,
    presets: &[(String, PlayerSettings)],
    actions: &mut Vec<ScreenAction>,
) {
    ui.set_min_width(240.0);
    widgets::caption(ui, &format!("Send to player {deck}"));
    let defaults = PlayerSettings::default();
    if ui
        .button("Player Defaults")
        .on_hover_text("The settings players ship with")
        .clicked()
    {
        actions.push(ScreenAction::SendSettings(
            deck,
            "Player Defaults".into(),
            defaults,
        ));
        ui.close_menu();
    }
    for (name, settings) in presets {
        if ui
            .button(name)
            .on_hover_text(remote::summary(settings, 4))
            .clicked()
        {
            actions.push(ScreenAction::SendSettings(
                deck,
                name.clone(),
                settings.clone(),
            ));
            ui.close_menu();
        }
    }
    if presets.is_empty() {
        widgets::hint(ui, "No presets saved yet.");
    }
    ui.separator();
    if ui.button("Edit Presets…").clicked() {
        actions.push(ScreenAction::EditPresets(deck));
        ui.close_menu();
    }
}

/// The round play/stop button. Fader start can only start or stop, so the stopped
/// glyph is a square rather than pause bars.
fn transport_button(ui: &mut Ui, playing: bool, color: Color32) -> egui::Response {
    let size = 30.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let painter = ui.painter();
    let enabled = ui.is_enabled();
    let ring = if playing {
        pal::PLAY
    } else if enabled && response.hovered() {
        color
    } else {
        pal::BG_CONTROL_ACTIVE.get()
    };
    painter.circle_filled(rect.center(), size / 2.0, pal::BG_CONTROL);
    painter.circle_stroke(rect.center(), size / 2.0 - 1.0, Stroke::new(2.0_f32, ring));
    let glyph = if enabled { pal::TEXT } else { pal::TEXT_FAINT };
    if playing {
        painter.rect_filled(
            Rect::from_center_size(rect.center(), Vec2::splat(size * 0.3)),
            CornerRadius::same(2),
            glyph,
        );
    } else {
        widgets::paint_transport_glyph(painter, rect, false, *glyph);
    }
    response
}

/// Where a screen and its housing go in `space`: the screen at its own shape and
/// as large as fits, the housing close around it with room for the model's name.
/// Returns the housing and the screen.
fn housing(space: Rect, model: Model) -> (Rect, Rect) {
    let margin = (space.width() * 0.012).clamp(6.0, 14.0);
    let label = if space.height() > 240.0 {
        BEZEL_LABEL
    } else {
        0.0
    };
    let lcd = model.fit(Rect::from_min_max(
        space.min + vec2(margin, margin + label),
        space.max - vec2(margin, margin),
    ));
    (
        Rect::from_min_max(
            lcd.min - vec2(margin, margin + label),
            lcd.max + vec2(margin, margin),
        ),
        lcd,
    )
}

/// The player's housing around its screen, with the model printed above it when
/// there is room, edged in red while the channel is on the air, as players
/// light their jog rings. When the layout is overridden, the right side says
/// which screen is being drawn.
fn paint_bezel(ui: &Ui, bezel: Rect, lcd: Rect, screen: &Screen) {
    let painter = ui.painter_at(bezel.expand(2.0));
    let corner = CornerRadius::same(theme::R_LARGE);
    painter.rect_filled(bezel, corner, BEZEL);
    let edge = if screen.status.is_on_air() {
        Stroke::new(3.0_f32, pal::ON_AIR)
    } else {
        Stroke::new(1.0_f32, BEZEL_EDGE)
    };
    painter.rect_stroke(bezel, corner, edge, StrokeKind::Inside);
    if lcd.top() - bezel.top() < BEZEL_LABEL {
        return;
    }
    let y = lcd.top() - BEZEL_LABEL / 2.0 - 1.0;
    painter.text(
        pos2(lcd.left() + 2.0, y),
        Align2::LEFT_CENTER,
        &screen.info.name,
        theme::cdj_font(11.0),
        BEZEL_TEXT,
    );
    let right = if screen.display_choice.is_some() {
        format!("as {}", screen.display_style().label())
    } else if screen.is_virtual {
        "VIRTUAL DECK".to_string()
    } else {
        screen.display_auto.label().to_string()
    };
    painter.text(
        pos2(lcd.right() - 2.0, y),
        Align2::RIGHT_CENTER,
        right,
        theme::cdj_font(10.0),
        BEZEL_TEXT,
    );
}

/// The columns and rows that make `count` screens closest to their natural shape.
fn grid_for(count: usize, area: Vec2, gap: f32) -> (usize, usize) {
    let count = count.max(1);
    (1..=count)
        .map(|cols| (cols, count.div_ceil(cols)))
        .min_by(|a, b| {
            let misfit = |(cols, rows): (usize, usize)| {
                let w = (area.x - gap * (cols - 1) as f32) / cols as f32;
                let h = (area.y - gap * (rows - 1) as f32) / rows as f32;
                if w <= 0.0 || h <= 0.0 {
                    f32::INFINITY
                } else {
                    (w / h / SCREEN_ASPECT).ln().abs()
                }
            };
            misfit(*a).total_cmp(&misfit(*b))
        })
        .unwrap_or((1, 1))
}

/// How long ago something happened, briefly.
fn ago(elapsed: Duration) -> String {
    match elapsed.as_secs() {
        0..=9 => "just now".to_string(),
        s @ 10..=59 => format!("{s}s ago"),
        s @ 60..=3599 => format!("{} min ago", s / 60),
        s => format!("{} h ago", s / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_keeps_screens_close_to_their_shape() {
        assert_eq!(grid_for(1, vec2(1600.0, 1000.0), 12.0), (1, 1));
        assert_eq!(grid_for(2, vec2(1600.0, 600.0), 12.0), (2, 1));
        assert_eq!(grid_for(2, vec2(800.0, 1200.0), 12.0), (1, 2));
        assert_eq!(grid_for(3, vec2(1600.0, 1000.0), 12.0), (2, 2));
        assert_eq!(grid_for(4, vec2(1600.0, 1000.0), 12.0), (2, 2));
        assert_eq!(grid_for(6, vec2(1920.0, 1080.0), 12.0), (3, 2));
    }

    #[test]
    fn grid_survives_degenerate_areas() {
        assert_eq!(grid_for(0, vec2(800.0, 600.0), 12.0), (1, 1));
        let (cols, rows) = grid_for(4, vec2(0.0, 0.0), 12.0);
        assert!(cols * rows >= 4);
    }

    #[test]
    fn ago_is_brief() {
        assert_eq!(ago(Duration::from_secs(3)), "just now");
        assert_eq!(ago(Duration::from_secs(42)), "42s ago");
        assert_eq!(ago(Duration::from_secs(150)), "2 min ago");
        assert_eq!(ago(Duration::from_secs(7300)), "2 h ago");
    }
}
