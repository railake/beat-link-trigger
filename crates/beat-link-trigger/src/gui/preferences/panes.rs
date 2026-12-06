//! What each pane of the Settings window holds. The settings are the same ones
//! the library pages edit, applied the same way, so the two never disagree.

use super::super::theme::{self, pal};
use super::super::widgets::{self, Led, Segment};
use super::super::{dialogs, recorder, services, Gui, Page};
use super::index::{self, Pane};
use super::{hairline, section, Reveal};
use crate::app::OnlineState;
use crate::config::Appearance;
use crate::config::DisplayStyle;
use beat_link::data::WaveformStyle;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, CornerRadius, Frame, Layout, Margin, Painter, Rect, RichText,
    Sense, Stroke, StrokeKind, Ui,
};
use std::path::{Path, PathBuf};

/// The longest device name the players show (DJ Link names are 20 bytes).
const DEVICE_NAME_LIMIT: usize = 20;

/// Text typed into the window's fields before it is applied, and the last
/// outcome to report.
pub(in crate::gui) struct Fields {
    device_name: Option<String>,
    /// The setting `device_name` was last loaded from or applied as; when the
    /// setting no longer matches, it changed elsewhere and the field reloads.
    device_name_seen: Option<String>,
    key: String,
    remember_key: bool,
    recordings_folder: Option<String>,
    /// As `device_name_seen`, for `recordings_folder`.
    recordings_folder_seen: Option<String>,
    notice: Option<Notice>,
}

impl Default for Fields {
    fn default() -> Self {
        Fields {
            device_name: None,
            device_name_seen: None,
            key: String::new(),
            remember_key: true,
            recordings_folder: None,
            recordings_folder_seen: None,
            notice: None,
        }
    }
}

impl Fields {
    /// Reload fields from the settings next time they are drawn, which may
    /// have changed on the library pages while the window was closed.
    pub(super) fn reload(&mut self) {
        self.device_name = None;
        self.device_name_seen = None;
        self.recordings_folder = None;
        self.recordings_folder_seen = None;
    }
}

/// The result of something done on a pane, shown under its header.
struct Notice {
    pane: Pane,
    ok: bool,
    text: String,
}

impl Gui {
    pub(super) fn pane_ui(&mut self, ui: &mut Ui, pane: Pane, reveal: Option<Reveal>) {
        self.notice_ui(ui, pane);
        match pane {
            Pane::General => self.general_pane(ui, reveal),
            Pane::Network => self.network_pane(ui, reveal),
            Pane::Players => self.players_pane(ui, reveal),
            Pane::Link => self.link_pane(ui, reveal),
            Pane::Outputs => self.outputs_pane(ui, reveal),
            Pane::Recording => self.recording_pane(ui, reveal),
        }
    }

    fn notify(&mut self, pane: Pane, result: Result<String, String>) {
        let (ok, text) = match result {
            Ok(text) => (true, text),
            Err(text) => (false, text),
        };
        self.preferences.fields.notice = Some(Notice { pane, ok, text });
    }

    fn notice_ui(&mut self, ui: &mut Ui, pane: Pane) {
        let Some(notice) = self
            .preferences
            .fields
            .notice
            .as_ref()
            .filter(|n| n.pane == pane)
        else {
            return;
        };
        let color = if notice.ok {
            pal::OK.get()
        } else {
            pal::ERR.get()
        };
        let mut dismiss = false;
        ui.add_space(10.0);
        Frame::new()
            .fill(color.gamma_multiply(0.14))
            .corner_radius(CornerRadius::same(theme::R_LARGE))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    widgets::led(ui, color, Led::Lit, 12.0);
                    ui.add(
                        egui::Label::new(RichText::new(&notice.text).size(12.5).color(pal::TEXT))
                            .wrap(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        dismiss = super::super::icons::button(
                            ui,
                            super::super::icons::Icon::Close,
                            "Dismiss",
                        )
                        .clicked();
                    });
                });
            });
        if dismiss {
            self.preferences.fields.notice = None;
        }
    }

    // ------------------------------------------------------------------ General

    fn general_pane(&mut self, ui: &mut Ui, reveal: Option<Reveal>) {
        section(ui, "Display", reveal, |rows| {
            rows.wide(&index::APPEARANCE, |ui| {
                let current = self.app.settings.read().appearance;
                if let Some(choice) = appearance_picker(ui, current) {
                    self.app.settings.write().appearance = choice;
                }
            });
        });
        let path = self
            .app
            .settings_path
            .read()
            .clone()
            .unwrap_or_else(crate::config::default_preferences_path);
        let (mut save, mut show) = (false, false);
        section(ui, "Configuration", reveal, |rows| {
            rows.row_detail(
                &index::CONFIG_FILE,
                Some(&path.display().to_string()),
                |ui| {
                    save = ui.button("Save Now").clicked();
                    show = ui.button(recorder::reveal_label()).clicked();
                },
            );
        });
        if save {
            let result = self
                .app
                .save(None)
                .map(|p| format!("Saved {}.", dialogs::short_path(&p)))
                .map_err(|e| format!("Unable to save: {e}"));
            self.notify(Pane::General, result);
        }
        if show {
            self.show_file(Pane::General, &path);
        }
    }

    /// Show a file in the Finder (or its folder, before it has been written).
    fn show_file(&mut self, pane: Pane, path: &Path) {
        let target = if path.exists() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        if let Err(e) = recorder::reveal(target) {
            self.notify(
                pane,
                Err(format!(
                    "Unable to show {}: {e}",
                    dialogs::short_path(target)
                )),
            );
        }
    }

    // ------------------------------------------------------------------ Pro DJ Link

    fn network_pane(&mut self, ui: &mut Ui, reveal: Option<Reveal>) {
        let ctx = ui.ctx().clone();
        let state = self.app.online_state();
        let vcdj = &self.app.link.virtual_cdj;
        let (led, title, detail) = match state {
            OnlineState::Online => (
                (pal::OK.get(), Led::Lit),
                format!("Online as {} #{}", vcdj.device_name(), vcdj.device_number()),
                self.app.player_number_note().unwrap_or_default(),
            ),
            OnlineState::Connecting => (
                (pal::WARN.get(), Led::Armed),
                "Looking for DJ Link devices…".to_string(),
                "Make sure this computer is on the same network as the players.".to_string(),
            ),
            OnlineState::Failed => (
                (pal::ERR.get(), Led::Lit),
                "Couldn't connect".to_string(),
                self.app.connection_problem().unwrap_or_default(),
            ),
            OnlineState::Offline => (
                (pal::TEXT_FAINT.get(), Led::Off),
                "Offline".to_string(),
                "Go online to watch the players and run triggers.".to_string(),
            ),
        };
        let (mut toggle_online, mut open_archives) = (false, false);
        let fields = &mut self.preferences.fields;
        let saved_name = self.app.settings.read().device_name.clone();
        if fields.device_name_seen.as_ref() != Some(&saved_name) {
            fields.device_name = Some(saved_name.clone());
            fields.device_name_seen = Some(saved_name);
        }
        let name = fields.device_name.get_or_insert_with(String::new);
        let mut new_name = None;
        section(ui, "Connection", reveal, |rows| {
            rows.status(&index::NETWORK_STATUS, led, &title, &detail, |ui| {
                let label = match state {
                    OnlineState::Offline => "Go Online",
                    OnlineState::Failed => "Reconnect",
                    OnlineState::Connecting => "Cancel",
                    OnlineState::Online => "Disconnect",
                };
                toggle_online = if matches!(state, OnlineState::Offline | OnlineState::Failed) {
                    widgets::primary_button(ui, label).clicked()
                } else {
                    ui.button(label).clicked()
                };
            });
            rows.row(&index::DEVICE_NAME, |ui| {
                let edit = egui::TextEdit::singleline(name)
                    .char_limit(DEVICE_NAME_LIMIT)
                    .hint_text("BeatLinkTrigger")
                    .desired_width(190.0);
                if ui.add(edit).changed() && !name.trim().is_empty() {
                    new_name = Some(name.trim().to_string());
                }
            });
        });
        if let Some(name) = new_name {
            self.app.settings.write().device_name = name.clone();
            self.preferences.fields.device_name_seen = Some(name);
        }
        section(ui, "Device Library Plus", reveal, |rows| {
            rows.wide(&index::DATABASE_KEY, |ui| self.database_key_controls(ui));
            open_archives = rows.link(&index::OPEN_ARCHIVES, "Opus Quad Archives");
        });
        if toggle_online {
            self.toggle_online();
        }
        if open_archives {
            self.show_in_main_window(&ctx, Page::Archives);
        }
    }

    fn database_key_controls(&mut self, ui: &mut Ui) {
        if !beat_link::MetadataArchives::device_library_plus_supported() {
            widgets::hint(
                ui,
                "This build was made without Device Library Plus (SQLCipher) support.",
            );
            return;
        }
        let has_key = self.app.has_database_key();
        let fields = &mut self.preferences.fields;
        let (mut set, mut forget) = (false, false);
        ui.horizontal(|ui| {
            widgets::led(
                ui,
                pal::OK.get(),
                if has_key { Led::Lit } else { Led::Off },
                12.0,
            );
            ui.label(
                RichText::new(if has_key {
                    "A database key is set"
                } else {
                    "No database key"
                })
                .size(12.5)
                .color(pal::TEXT_DIM),
            );
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut fields.key)
                    .password(true)
                    .hint_text("Database key")
                    .desired_width(200.0),
            );
            widgets::toggle(ui, &mut fields.remember_key)
                .on_hover_text("Keep the key for the next time Beat Link Trigger starts");
            ui.label(RichText::new("Remember").color(pal::TEXT_DIM));
            ui.add_space(6.0);
            set = ui
                .add_enabled(!fields.key.trim().is_empty(), egui::Button::new("Set Key"))
                .clicked();
            forget = ui
                .add_enabled(has_key, egui::Button::new("Forget Key"))
                .clicked();
        });
        if std::env::var(crate::config::DATABASE_KEY_ENV).is_ok() {
            widgets::hint(
                ui,
                format!(
                    "The {} environment variable supplies a key at startup.",
                    crate::config::DATABASE_KEY_ENV
                ),
            );
        }
        if set {
            let key = std::mem::take(&mut fields.key);
            let result = self.app.set_database_key(Some(key), fields.remember_key);
            self.notify(
                Pane::Network,
                result
                    .map(|()| "Database key set.".to_string())
                    .map_err(|e| format!("Unable to store the database key: {e}")),
            );
        }
        if forget {
            let result = self.app.set_database_key(None, true);
            self.notify(
                Pane::Network,
                result
                    .map(|()| "Database key forgotten.".to_string())
                    .map_err(|e| format!("Unable to remove the stored key: {e}")),
            );
        }
    }

    // ------------------------------------------------------------------ Players

    fn players_pane(&mut self, ui: &mut Ui, reveal: Option<Reveal>) {
        let ctx = ui.ctx().clone();
        let players = self.waveform_players();
        let mut waveform_changes = Vec::new();
        let mut display_changes = Vec::new();
        section(ui, "Decks", reveal, |rows| {
            rows.wide(&index::WAVEFORM_COLOR, |ui| {
                for (i, (number, model)) in players.iter().enumerate() {
                    if i > 0 {
                        hairline(ui);
                    }
                    if let Some(choice) = self.waveform_choice(ui, *number, model) {
                        waveform_changes.push((*number, choice));
                    }
                }
            });
            rows.wide(&index::DISPLAY_STYLE, |ui| {
                for (i, (number, model)) in players.iter().enumerate() {
                    if i > 0 {
                        hairline(ui);
                    }
                    if let Some(choice) = self.display_choice(ui, *number, model) {
                        display_changes.push((*number, choice));
                    }
                }
            });
        });
        for (number, choice) in waveform_changes {
            self.set_waveform_style(number, choice);
        }
        for (number, choice) in display_changes {
            self.set_display_style(number, choice);
        }
        #[cfg(feature = "dvs")]
        self.dvs_section(ui, reveal);
        let mut screens = self.cdj_screen.open;
        let mut open_remote = false;
        section(ui, "Windows", reveal, |rows| {
            rows.row(&index::CDJ_SCREENS, |ui| {
                widgets::toggle(ui, &mut screens).on_hover_text(format!(
                    "Show the CDJ Screens window ({})",
                    ui.ctx()
                        .format_shortcut(&super::super::cdj_screen::TOGGLE_SCREENS)
                ));
            });
            open_remote = rows.link(&index::OPEN_REMOTE, "Player Remote");
        });
        self.cdj_screen.open = screens;
        if open_remote {
            self.show_in_main_window(&ctx, Page::Remote);
        }
    }

    #[cfg(feature = "dvs")]
    fn dvs_section(&mut self, ui: &mut Ui, reveal: Option<Reveal>) {
        let mut enabled = self.app.dvs.is_enabled();
        let mut toggle = false;
        section(ui, "DVS / Performance", reveal, |rows| {
            rows.row(&index::DVS_MODE, |ui| {
                toggle = widgets::toggle(ui, &mut enabled).changed();
            });
            rows.wide(&index::DVS_HID, |ui| {
                match crate::dvs::list_devices() {
                    Ok(devices) if devices.is_empty() => {
                        ui.label(RichText::new("No Pioneer HID device on USB. Put a CDJ in LINK CONTROL (USB MIDI) and connect it (or the DJM) to this Mac.").size(12.0).color(pal::TEXT_DIM));
                    }
                    Ok(devices) => {
                        ui.label(RichText::new(format!("{} HID interface(s) — bind one per virtual deck from the deck menu once mode is on.", devices.len())).size(12.0).color(pal::TEXT_DIM));
                        for d in devices {
                            ui.label(RichText::new(format!("• {} ({:04x}:{:04x})", if d.product.is_empty() { "Pioneer device" } else { &d.product }, d.vendor_id, d.product_id)).size(12.0).color(pal::TEXT));
                        }
                    }
                    Err(e) => {
                        ui.label(RichText::new(format!("HID: {e}")).size(12.0).color(pal::ERR));
                    }
                }
            });
        });
        if toggle {
            match self.app.set_dvs_enabled(enabled) {
                Ok(()) => {
                    let msg = if enabled {
                        "DVS / Performance mode on. Add a virtual deck, press play, and scrub the waveform — audio plays here. Plug a CDJ over USB in controller mode for its needle pad."
                    } else {
                        "DVS / Performance mode off."
                    };
                    self.notify(Pane::Players, Ok(msg.into()));
                }
                Err(e) => self.notify(
                    Pane::Players,
                    Err(format!("Unable to change DVS mode: {e}")),
                ),
            }
        }
    }

    /// The players to offer a waveform color or screen style for: those reporting
    /// status and those with a choice saved, or players 1 to 4 when there are none.
    fn waveform_players(&self) -> Vec<(u8, String)> {
        let settings = self.app.settings.read();
        let mut players: Vec<(u8, String)> = self
            .app
            .devices()
            .into_iter()
            .filter(|d| d.status.is_some())
            .map(|d| (d.number, d.name))
            .collect();
        for number in settings
            .waveform_styles
            .keys()
            .chain(settings.display_styles.keys())
        {
            if !players.iter().any(|(n, _)| n == number) {
                players.push((*number, String::new()));
            }
        }
        drop(settings);
        if players.is_empty() {
            players = (1..=4).map(|n| (n, String::new())).collect();
        }
        players.sort_by_key(|(n, _)| *n);
        players.dedup_by_key(|(n, _)| *n);
        players
    }

    /// One player's waveform color line. Returns the new choice when changed.
    fn waveform_choice(
        &self,
        ui: &mut Ui,
        number: u8,
        model: &str,
    ) -> Option<Option<WaveformStyle>> {
        let mut choice = self
            .app
            .settings
            .read()
            .waveform_styles
            .get(&number)
            .copied();
        let auto = self.auto_waveform_style(number, model);
        let auto_label = format!("Auto · {}", auto.style.label());
        let auto_tip = if auto.detected {
            "Read from the settings on the media its track came from"
        } else {
            "Judged from the player's model"
        };
        let mut segments = vec![Segment::new(None, auto_label.as_str()).tooltip(auto_tip)];
        segments.extend(WaveformStyle::ALL.map(|style| Segment::new(Some(style), style.label())));
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.set_min_height(30.0);
            widgets::deck_tile(ui, number, 20.0);
            ui.label(RichText::new(format!("Player {number}")).color(pal::TEXT));
            if !model.is_empty() {
                ui.label(RichText::new(model).size(11.5).color(pal::TEXT_FAINT));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                changed =
                    widgets::segmented(ui, ("settings-waveform", number), &mut choice, &segments);
            });
        });
        changed.then_some(choice)
    }

    /// One player's CDJ screen style line. Returns the new choice when changed.
    fn display_choice(&self, ui: &mut Ui, number: u8, model: &str) -> Option<Option<DisplayStyle>> {
        let mut choice = self
            .app
            .settings
            .read()
            .display_styles
            .get(&number)
            .copied();
        let is_virtual = model == "Simulated CDJ";
        let auto = if model.is_empty() {
            DisplayStyle::Nxs2
        } else {
            DisplayStyle::for_player(model, is_virtual)
        };
        let auto_label = format!("Auto · {}", auto.label());
        let auto_tip = if model.is_empty() {
            "Judged from the player's model when it connects"
        } else {
            "What this player's model shows"
        };
        let mut segments = vec![Segment::new(None, auto_label.as_str()).tooltip(auto_tip)];
        segments.extend(DisplayStyle::ALL.map(|style| Segment::new(Some(style), style.label())));
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.set_min_height(30.0);
            widgets::deck_tile(ui, number, 20.0);
            ui.label(RichText::new(format!("Player {number}")).color(pal::TEXT));
            if !model.is_empty() {
                ui.label(RichText::new(model).size(11.5).color(pal::TEXT_FAINT));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                changed =
                    widgets::segmented(ui, ("settings-display", number), &mut choice, &segments);
            });
        });
        changed.then_some(choice)
    }

    // ------------------------------------------------------------------ Ableton Link

    fn link_pane(&mut self, ui: &mut Ui, reveal: Option<Reveal>) {
        let ctx = ui.ctx().clone();
        let state = self.app.carabiner.state();
        let current = self.app.settings.read().carabiner.clone();
        let mut cfg = current.clone();
        let (mut connect, mut disconnect, mut open_link) = (false, false, false);
        let host = &mut self.services.carabiner_host;
        section(ui, "Carabiner", reveal, |rows| {
            let (led, title, detail) = if state.connected {
                (
                    (pal::SYNC, Led::Lit),
                    "Connected",
                    format!(
                        "Carabiner {} at {}:{}",
                        state.version.clone().unwrap_or_default(),
                        cfg.host,
                        cfg.port
                    ),
                )
            } else {
                (
                    (pal::SYNC, Led::Off),
                    "Not connected",
                    "Start Carabiner, then connect.".to_string(),
                )
            };
            rows.status(&index::CARABINER_STATUS, led, title, &detail, |ui| {
                if state.connected {
                    disconnect = ui.button("Disconnect").clicked();
                } else {
                    connect = widgets::primary_button(ui, "Connect").clicked();
                }
            });
            rows.row(&index::CARABINER_HOST, |ui| {
                ui.add_enabled(
                    !state.connected,
                    egui::TextEdit::singleline(host)
                        .hint_text("127.0.0.1")
                        .desired_width(190.0),
                );
            });
            rows.row(&index::CARABINER_PORT, |ui| {
                ui.add_enabled(
                    !state.connected,
                    egui::DragValue::new(&mut cfg.port).range(1..=65535),
                );
            });
        });
        section(ui, "Timing", reveal, |rows| {
            rows.row(&index::LINK_LATENCY, |ui| {
                ui.add(
                    egui::DragValue::new(&mut cfg.latency_ms)
                        .range(0..=500)
                        .suffix(" ms"),
                );
            });
            rows.row(&index::LINK_BARS, |ui| {
                widgets::toggle(ui, &mut cfg.bars);
            });
            open_link = rows.link(&index::OPEN_LINK, "Ableton Link");
        });
        if connect {
            cfg.host = self.services.carabiner_host.trim().to_string();
            if let Err(e) = self.app.carabiner.connect(&cfg.host, cfg.port) {
                self.notify(
                    Pane::Link,
                    Err(format!(
                        "Unable to connect to Carabiner: {e}. Is it running?"
                    )),
                );
            }
        }
        if disconnect {
            self.app.carabiner.disconnect();
        }
        if cfg != current {
            self.app.carabiner.configure(&cfg);
            self.app.settings.write().carabiner = cfg;
        }
        if open_link {
            self.show_in_main_window(&ctx, Page::Link);
        }
    }

    // ------------------------------------------------------------------ Outputs

    fn outputs_pane(&mut self, ui: &mut Ui, reveal: Option<Reveal>) {
        let mut overlay = self.app.settings.read().overlay.clone();
        let running = self.app.overlay_port();
        let s = &mut self.services;
        section(ui, "OBS overlay", reveal, |rows| {
            let detail = match running {
                Some(port) => format!("Serving at http://127.0.0.1:{port}/"),
                None if overlay.enabled => {
                    "Not running: the port may be in use (see Logs).".to_string()
                }
                None => "Off".to_string(),
            };
            rows.row_detail(&index::OVERLAY_ENABLED, Some(&detail), |ui| {
                widgets::toggle(ui, &mut overlay.enabled);
            });
            rows.row(&index::OVERLAY_PORT, |ui| {
                // Applied once the drag or typing ends: every step would restart the server.
                services::committed_drag(ui, &mut s.overlay_port, &mut overlay.port, 1..=65535, "");
            });
            rows.row(&index::OVERLAY_TEMPLATE, |ui| {
                if committed_path_control(ui, &mut s.template, "Built-in template", || {
                    dialogs::choose_file("Overlay Template", "HTML template", &["html", "htm"])
                }) {
                    overlay.template = services::optional_path(&s.template);
                }
            });
            rows.row(&index::OVERLAY_PUBLIC, |ui| {
                if committed_path_control(ui, &mut s.public_folder, "None", || {
                    dialogs::choose_folder("Overlay Public Folder")
                }) {
                    overlay.public_folder = services::optional_path(&s.public_folder);
                }
            });
        });
        if overlay != self.app.settings.read().overlay {
            self.app.settings.write().overlay = overlay;
            self.app.apply_services();
        }

        let mut playlist = self.app.settings.read().playlist.clone();
        let writing = self.app.playlist_file();
        let s = &mut self.services;
        section(ui, "Playlist writer", reveal, |rows| {
            let detail = match &writing {
                Some(file) => format!("Writing to {}", dialogs::short_path(file)),
                None if playlist.enabled && playlist.file.is_none() => {
                    "Choose a file to write to.".to_string()
                }
                None if playlist.enabled => {
                    "Not writing: the file could not be opened (see Logs).".to_string()
                }
                None => "Off".to_string(),
            };
            rows.row_detail(&index::PLAYLIST_ENABLED, Some(&detail), |ui| {
                widgets::toggle(ui, &mut playlist.enabled);
            });
            rows.row(&index::PLAYLIST_FILE, |ui| {
                if committed_path_control(ui, &mut s.playlist_file, "playlist.csv", || {
                    dialogs::choose_save_file("Playlist File", "CSV", &["csv"], "playlist.csv")
                }) {
                    playlist.file = services::optional_path(&s.playlist_file);
                }
            });
            rows.row(&index::PLAYLIST_MIN, |ui| {
                // Applied once the drag or typing ends: every step would reopen the writer.
                services::committed_drag(
                    ui,
                    &mut s.min_play_seconds,
                    &mut playlist.min_play_seconds,
                    0..=600,
                    " s",
                );
            });
            rows.row(&index::PLAYLIST_MASTER, |ui| {
                widgets::toggle(ui, &mut playlist.master_only);
            });
            rows.row(&index::PLAYLIST_APPEND, |ui| {
                widgets::toggle(ui, &mut playlist.append);
            });
        });
        services::apply_playlist(&self.app, playlist);
    }

    // ------------------------------------------------------------------ Recording

    fn recording_pane(&mut self, ui: &mut Ui, reveal: Option<Reveal>) {
        let ctx = ui.ctx().clone();
        let recording = self.app.recorder.status().recording;
        let current = self.app.settings.read().recorder.clone();
        let mut cfg = current.clone();
        let mut open_recorder = false;
        section(ui, "Input", reveal, |rows| {
            open_recorder = rows.link(&index::OPEN_RECORDER, "Set Recorder");
        });
        if recording {
            ui.add_space(8.0);
            widgets::hint(
                ui,
                "A recording is under way: these settings can be changed once it stops.",
            );
        }
        let saved_folder = cfg
            .folder
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let fields = &mut self.preferences.fields;
        if fields.recordings_folder_seen.as_ref() != Some(&saved_folder) {
            fields.recordings_folder = Some(saved_folder.clone());
            fields.recordings_folder_seen = Some(saved_folder);
        }
        let folder = fields.recordings_folder.get_or_insert_with(String::new);
        ui.add_enabled_ui(!recording, |ui| {
            section(ui, "Files", reveal, |rows| {
                rows.row(&index::REC_FOLDER, |ui| {
                    let default = crate::recorder::default_folder().display().to_string();
                    if path_control(ui, folder, &default, || {
                        dialogs::choose_folder("Recordings Folder")
                    }) {
                        let text = folder.trim();
                        cfg.folder = (!text.is_empty()).then(|| PathBuf::from(text));
                    }
                });
                let name = if cfg.name.trim().is_empty() {
                    "Set".to_string()
                } else {
                    cfg.name.trim().to_string()
                };
                let example = format!(
                    "For example: {} {name}.{}",
                    chrono::Local::now().format("%Y-%m-%d %H-%M"),
                    cfg.format.extension()
                );
                rows.row_detail(&index::REC_NAME, Some(&example), |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut cfg.name)
                            .hint_text("Set")
                            .desired_width(190.0),
                    );
                });
                rows.wide(&index::REC_FORMAT, |ui| {
                    ui.horizontal(|ui| recorder::format_controls(ui, &mut cfg));
                });
            });
            section(ui, "Tracklist", reveal, |rows| {
                rows.row(&index::REC_MIN_PLAY, |ui| {
                    ui.add(
                        egui::DragValue::new(&mut cfg.min_play_seconds)
                            .range(0..=600)
                            .suffix(" s"),
                    );
                });
                rows.row(&index::REC_ON_AIR, |ui| {
                    widgets::toggle(ui, &mut cfg.on_air_only);
                });
            });
        });
        if cfg.folder != current.folder {
            // Our own edit: keep the typed text (e.g. a trailing space).
            self.preferences.fields.recordings_folder_seen = Some(
                cfg.folder
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
            );
        }
        if cfg != current {
            self.save_recorder_settings(cfg);
        }
        if open_recorder {
            self.show_in_main_window(&ctx, Page::Recorder);
        }
    }
}

/// A path field for a right-aligned row: Choose… at the right edge, the text
/// to its left. Returns true when the path changed.
fn path_control(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    choose: impl FnOnce() -> Option<PathBuf>,
) -> bool {
    let (field, chosen) = path_control_row(ui, text, hint, choose);
    chosen || field.changed()
}

/// Like [`path_control`], but true only once the path is finished (the field
/// loses focus, or a path is chosen): for settings that open a file or restart a
/// server, which would otherwise act on every partial path typed on the way.
fn committed_path_control(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    choose: impl FnOnce() -> Option<PathBuf>,
) -> bool {
    let (field, chosen) = path_control_row(ui, text, hint, choose);
    chosen || field.lost_focus()
}

fn path_control_row(
    ui: &mut Ui,
    text: &mut String,
    hint: &str,
    choose: impl FnOnce() -> Option<PathBuf>,
) -> (egui::Response, bool) {
    let mut chosen = false;
    if ui.button("Choose…").clicked() {
        if let Some(path) = choose() {
            *text = path.display().to_string();
            chosen = true;
        }
    }
    let width = ui.available_width().min(230.0);
    let field = ui
        .add(
            egui::TextEdit::singleline(text)
                .hint_text(hint)
                .desired_width(width),
        )
        .on_hover_text(text.as_str());
    (field, chosen)
}

/// System, Light and Dark as little windows to pick from, as macOS offers
/// them. Returns the appearance picked, if it changed.
fn appearance_picker(ui: &mut Ui, current: Appearance) -> Option<Appearance> {
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for appearance in Appearance::ALL {
            let selected = appearance == current;
            let (rect, response) = ui.allocate_exact_size(vec2(108.0, 94.0), Sense::click());
            let preview = Rect::from_min_size(rect.min + vec2(4.0, 4.0), vec2(100.0, 64.0));
            paint_appearance(ui.painter(), preview, appearance);
            let ring = if selected {
                Some(Stroke::new(2.5_f32, pal::ACCENT.get()))
            } else if response.hovered() {
                Some(Stroke::new(1.5_f32, pal::CHROME_EDGE.get()))
            } else {
                None
            };
            if let Some(ring) = ring {
                ui.painter().rect_stroke(
                    preview.expand(3.0),
                    CornerRadius::same(11),
                    ring,
                    StrokeKind::Middle,
                );
            }
            let label = if selected {
                pal::TEXT.get()
            } else {
                pal::TEXT_DIM.get()
            };
            ui.painter().text(
                pos2(preview.center().x, preview.bottom() + 15.0),
                Align2::CENTER_CENTER,
                appearance.label(),
                theme::display_font(12.0),
                label,
            );
            if response.clicked() && !selected {
                picked = Some(appearance);
            }
        }
    });
    picked
}

/// A little window in one appearance, or split down the middle for System.
fn paint_appearance(painter: &Painter, rect: Rect, appearance: Appearance) {
    match appearance {
        Appearance::Light => paint_window(painter, rect, true),
        Appearance::Dark => paint_window(painter, rect, false),
        Appearance::System => {
            let middle = rect.center().x;
            paint_window(&painter.with_clip_rect(rect.with_max_x(middle)), rect, true);
            paint_window(
                &painter.with_clip_rect(rect.with_min_x(middle)),
                rect,
                false,
            );
        }
    }
}

/// This program's main window in miniature: source list, waveform strip,
/// library, in the given appearance's colors.
fn paint_window(painter: &Painter, rect: Rect, light: bool) {
    let radius = CornerRadius::same(8);
    painter.rect_filled(rect, radius, pal::BG_LIBRARY.pick(light));
    let sidebar = rect.with_max_x(rect.left() + rect.width() * 0.3);
    painter.rect_filled(
        sidebar,
        CornerRadius {
            nw: 8,
            sw: 8,
            ne: 0,
            se: 0,
        },
        pal::BG_SIDEBAR.pick(light),
    );
    for (i, color) in [pal::ERR, pal::WARN, pal::OK].iter().enumerate() {
        painter.circle_filled(
            pos2(sidebar.left() + 6.0 + i as f32 * 5.5, sidebar.top() + 6.0),
            1.8,
            color.dark,
        );
    }
    painter.rect_filled(
        Rect::from_min_size(
            sidebar.min + vec2(4.0, 14.0),
            vec2(sidebar.width() - 8.0, 6.0),
        ),
        CornerRadius::same(2),
        pal::ACCENT.pick(light),
    );
    for y in [25.0, 32.0, 39.0] {
        painter.rect_filled(
            Rect::from_min_size(
                sidebar.min + vec2(5.0, y),
                vec2(sidebar.width() - 14.0, 2.5),
            ),
            CornerRadius::same(1),
            pal::TEXT_FAINT.pick(light).gamma_multiply(0.6),
        );
    }
    // The waveform strip stays black in both appearances, as on the players.
    let strip = Rect::from_min_max(
        pos2(sidebar.right(), rect.top()),
        pos2(rect.right(), rect.top() + rect.height() * 0.38),
    );
    painter.rect_filled(
        strip,
        CornerRadius {
            ne: 8,
            ..CornerRadius::ZERO
        },
        pal::BG_WAVE,
    );
    let bars = 16;
    for i in 0..bars {
        let x = strip.left() + 4.0 + i as f32 * (strip.width() - 8.0) / bars as f32;
        let h = strip.height() * (0.2 + 0.3 * ((i as f32 * 1.7).sin().abs()));
        let color = if i < bars / 2 {
            pal::DECKS[0]
        } else {
            pal::DECKS[1]
        };
        painter.line_segment(
            [pos2(x, strip.center().y - h), pos2(x, strip.center().y + h)],
            Stroke::new(1.2_f32, color),
        );
    }
    for (i, y) in [0.52, 0.66, 0.80].iter().enumerate() {
        let width = (rect.right() - sidebar.right() - 12.0) * if i == 2 { 0.6 } else { 0.9 };
        let line = Rect::from_min_size(
            pos2(sidebar.right() + 6.0, rect.top() + rect.height() * y),
            vec2(width, 2.5),
        );
        painter.rect_filled(
            line,
            CornerRadius::same(1),
            pal::TEXT_DIM.pick(light).gamma_multiply(0.5),
        );
    }
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, pal::SEPARATOR_STRONG.pick(light)),
        StrokeKind::Inside,
    );
}
