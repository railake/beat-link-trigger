//! The Sync & Outputs pages: Ableton Link through Carabiner, the OBS overlay web
//! server, and the playlist writer. Each is a short form of grouped settings with
//! its live state at the top, like djay's preference popovers.

use super::theme::{self, pal};
use super::widgets::{self, Led, Segment};
use super::{dialogs, Gui};
use crate::app::App;
use crate::config::SyncMode;
use eframe::egui::{self, vec2, RichText, Ui};
use std::path::PathBuf;

/// Text being typed into service settings before it is applied, shared by
/// these pages and the Settings window so the two always agree.
pub struct ServicesState {
    pub(super) carabiner_host: String,
    pub(super) template: String,
    pub(super) public_folder: String,
    pub(super) playlist_file: String,
    /// Numbers being dragged or typed, applied once the edit is finished.
    pub(super) overlay_port: Option<u16>,
    pub(super) min_play_seconds: Option<u64>,
}

impl ServicesState {
    pub fn new(app: &App) -> Self {
        let s = app.settings.read();
        let path = |p: &Option<PathBuf>| {
            p.as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        };
        ServicesState {
            carabiner_host: s.carabiner.host.clone(),
            template: path(&s.overlay.template),
            public_folder: path(&s.overlay.public_folder),
            playlist_file: path(&s.playlist.file),
            overlay_port: None,
            min_play_seconds: None,
        }
    }
}

pub(super) fn optional_path(text: &str) -> Option<PathBuf> {
    let t = text.trim();
    (!t.is_empty()).then(|| PathBuf::from(t))
}

/// A number field whose value reaches `value` only once the edit is finished:
/// when a drag is released or the typed number is left. Until then it is held
/// in `pending`, so a setting that restarts something is not applied at every
/// step on the way.
pub(super) fn committed_drag<T: egui::emath::Numeric>(
    ui: &mut Ui,
    pending: &mut Option<T>,
    value: &mut T,
    range: std::ops::RangeInclusive<T>,
    suffix: &str,
) -> egui::Response {
    let mut v = pending.unwrap_or(*value);
    let r = ui.add(egui::DragValue::new(&mut v).range(range).suffix(suffix));
    *pending = commit_number(r.dragged() || r.has_focus(), v, value);
    r
}

/// Hold `v` while it is still being edited, otherwise store it in `value`.
fn commit_number<T: Copy>(editing: bool, v: T, value: &mut T) -> Option<T> {
    if editing {
        Some(v)
    } else {
        *value = v;
        None
    }
}

/// A page's centered column of settings.
pub(super) fn column<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    egui::ScrollArea::vertical()
        .show(ui, |ui| {
            let width = ui.available_width().min(680.0);
            ui.allocate_ui(vec2(width, 0.0), |ui| {
                ui.set_width(width);
                content(ui)
            })
            .inner
        })
        .inner
}

/// The big status line at the top of a service page.
fn status_banner(ui: &mut Ui, on: bool, color: egui::Color32, title: &str, detail: &str) {
    ui.horizontal(|ui| {
        widgets::led(ui, color, if on { Led::Lit } else { Led::Off }, 14.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(RichText::new(title).size(16.0).color(if on {
                pal::TEXT
            } else {
                pal::TEXT_DIM
            }));
            widgets::hint(ui, detail);
        });
    });
}

impl Gui {
    pub(super) fn link_page(&mut self, ui: &mut Ui) {
        widgets::page_title(
            ui,
            "Ableton Link",
            "Share tempo and beats with Ableton Live and other Link apps, through Carabiner.",
        );
        ui.add_space(12.0);
        column(ui, |ui| {
            let state = self.app.carabiner.state();
            let mut cfg = self.app.settings.read().carabiner.clone();

            widgets::group(ui, "Connection", |ui| {
                let detail = if state.connected {
                    format!(
                        "Carabiner {} at {}:{}",
                        state.version.clone().unwrap_or_default(),
                        cfg.host,
                        cfg.port
                    )
                } else {
                    "Carabiner is a small program that bridges to Link. Start it, then connect."
                        .to_string()
                };
                ui.horizontal(|ui| {
                    status_banner(
                        ui,
                        state.connected,
                        pal::SYNC,
                        if state.connected {
                            "Connected"
                        } else {
                            "Not connected"
                        },
                        &detail,
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if state.connected {
                            if ui.button("Disconnect").clicked() {
                                self.app.carabiner.disconnect();
                            }
                        } else if widgets::primary_button(ui, "Connect").clicked() {
                            cfg.host = self.services.carabiner_host.trim().to_string();
                            if let Err(e) = self.app.carabiner.connect(&cfg.host, cfg.port) {
                                self.err(format!(
                                    "Unable to connect to Carabiner: {e}. Is it running?"
                                ));
                            }
                        }
                    });
                });
                ui.add_space(10.0);
                widgets::form(ui, "carabiner-form", |f| {
                    f.row("Host", |ui| {
                        ui.add_enabled(
                            !state.connected,
                            egui::TextEdit::singleline(&mut self.services.carabiner_host)
                                .desired_width(200.0),
                        );
                        ui.label(RichText::new("Port").color(pal::TEXT_DIM));
                        ui.add_enabled(
                            !state.connected,
                            egui::DragValue::new(&mut cfg.port).range(1..=65535),
                        );
                    });
                    f.row("Latency", |ui| {
                        ui.add(
                            egui::DragValue::new(&mut cfg.latency_ms)
                                .range(0..=500)
                                .suffix(" ms"),
                        );
                        widgets::hint(ui, "How late Link's audio is heard, to line beats up");
                    });
                });
            });

            if state.connected {
                widgets::group(ui, "Link session", |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 28.0;
                        big_number(ui, "Tempo", &format!("{:.2}", state.link_bpm));
                        big_number(ui, "Peers", &state.link_peers.to_string());
                        big_number(
                            ui,
                            "Target",
                            &state
                                .target_bpm
                                .map(|t| format!("{t:.2}"))
                                .unwrap_or_else(|| "—".into()),
                        );
                    });
                });
            }

            widgets::group(ui, "Sync", |ui| {
                let mut mode = state.sync_mode;
                let segs = [
                    Segment::new(SyncMode::Off, "Off"),
                    Segment::new(SyncMode::Manual, "Triggers")
                        .tooltip("Triggers whose message is Link control the tempo"),
                    Segment::new(SyncMode::Passive, "Passive")
                        .tooltip("Link follows the DJ Link tempo master"),
                    Segment::new(SyncMode::Full, "Full")
                        .tooltip("Link and the players can each be tempo master"),
                ];
                ui.add_enabled_ui(state.connected, |ui| {
                    if widgets::segmented(ui, "sync-mode", &mut mode, &segs)
                        && mode != state.sync_mode
                    {
                        match self.app.carabiner.set_sync_mode(mode) {
                            Ok(()) => cfg.sync_mode = mode,
                            Err(e) => self.err(e),
                        }
                    }
                });
                widgets::hint(ui, sync_help(mode));
                ui.add_space(8.0);
                if matches!(state.sync_mode, SyncMode::Passive | SyncMode::Full) {
                    let vcdj = &self.app.link.virtual_cdj;
                    let mut synced = vcdj.is_synced();
                    if widgets::toggle_row(
                        ui,
                        "Sync Ableton Link to DJ Link",
                        "Link follows the tempo master's BPM and beats.",
                        &mut synced,
                    ) {
                        self.app.carabiner.sync_link(synced);
                    }
                    if state.sync_mode == SyncMode::Full {
                        let mut master = vcdj.is_tempo_master();
                        if widgets::toggle_row(
                            ui,
                            "Ableton Link is tempo master",
                            "The players follow Link. Works while BLT is acting as a player (1–4).",
                            &mut master,
                        ) {
                            self.app.carabiner.link_master(master);
                        }
                    }
                }
                widgets::toggle_row(
                    ui,
                    "Align at bar level",
                    "Line Link's bars up with the players' bars, not just beats.",
                    &mut cfg.bars,
                );
            });

            if cfg != self.app.settings.read().carabiner {
                self.app.carabiner.configure(&cfg);
                self.app.settings.write().carabiner = cfg;
            }
        });
    }

    pub(super) fn overlay_page(&mut self, ui: &mut Ui) {
        widgets::page_title(ui, "OBS Overlay", "A local web page showing what is playing, to add as a browser source in OBS or a stream.");
        ui.add_space(12.0);
        column(ui, |ui| {
            let mut cfg = self.app.settings.read().overlay.clone();
            let running = self.app.overlay_port();
            widgets::group(ui, "Server", |ui| {
                ui.horizontal(|ui| {
                    let detail = match running {
                        Some(port) => format!("Serving on port {port}"),
                        None if cfg.enabled => {
                            "Not running: the port may be in use (see Logs).".to_string()
                        }
                        None => "Turn the server on to serve the overlay.".to_string(),
                    };
                    status_banner(
                        ui,
                        running.is_some(),
                        pal::OK.get(),
                        if running.is_some() {
                            "Running"
                        } else {
                            "Stopped"
                        },
                        &detail,
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        widgets::toggle(ui, &mut cfg.enabled)
                            .on_hover_text("Run the overlay server");
                    });
                });
                if let Some(port) = running {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let url = format!("http://127.0.0.1:{port}/");
                        ui.hyperlink_to(RichText::new(&url).monospace(), &url);
                        if super::icons::button(ui, super::icons::Icon::Copy, "Copy the address")
                            .clicked()
                        {
                            self.pending_copy = Some(url.clone());
                        }
                        ui.hyperlink_to(
                            RichText::new("params.json").size(12.0),
                            format!("{url}params.json"),
                        );
                    });
                }
                ui.add_space(10.0);
                widgets::form(ui, "overlay-form", |f| {
                    f.row("Port", |ui| {
                        committed_drag(
                            ui,
                            &mut self.services.overlay_port,
                            &mut cfg.port,
                            1..=65535,
                            "",
                        )
                    });
                });
            });
            widgets::group(ui, "Appearance", |ui| {
                widgets::form(ui, "overlay-files", |f| {
                    f.row("Template", |ui| {
                        if dialogs::path_field_committed(
                            ui,
                            &mut self.services.template,
                            "Built-in template",
                            330.0,
                            || {
                                dialogs::choose_file(
                                    "Overlay Template",
                                    "HTML template",
                                    &["html", "htm"],
                                )
                            },
                        ) {
                            cfg.template = optional_path(&self.services.template);
                        }
                    });
                    f.row("Public folder", |ui| {
                        if dialogs::path_field_committed(
                            ui,
                            &mut self.services.public_folder,
                            "None (no extra files)",
                            330.0,
                            || dialogs::choose_folder("Overlay Public Folder"),
                        ) {
                            cfg.public_folder = optional_path(&self.services.public_folder);
                        }
                    });
                });
                widgets::hint(ui, "Leave the template empty to use the built-in one. Files in the public folder (images, CSS) are served alongside it.");
            });
            if cfg != self.app.settings.read().overlay {
                self.app.settings.write().overlay = cfg;
                self.app.apply_services();
            }
        });
    }

    pub(super) fn playlist_page(&mut self, ui: &mut Ui) {
        widgets::page_title(
            ui,
            "Playlist Writer",
            "Keep a CSV log of the tracks played, for set lists and royalty reports.",
        );
        ui.add_space(12.0);
        column(ui, |ui| {
            let mut cfg = self.app.settings.read().playlist.clone();
            let writing = self.app.playlist_file();
            widgets::group(ui, "Recording", |ui| {
                ui.horizontal(|ui| {
                    let detail = match &writing {
                        Some(f) => format!("Writing to {}", dialogs::short_path(f)),
                        None if cfg.enabled && cfg.file.is_none() => {
                            "Choose a file to write to.".to_string()
                        }
                        None if cfg.enabled => {
                            "Not writing: the file could not be opened (see Logs).".to_string()
                        }
                        None => "Turn on to log tracks as they are played.".to_string(),
                    };
                    status_banner(
                        ui,
                        writing.is_some(),
                        pal::ON_AIR,
                        if writing.is_some() {
                            "Recording"
                        } else {
                            "Off"
                        },
                        &detail,
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        widgets::toggle(ui, &mut cfg.enabled).on_hover_text("Write the playlist");
                    });
                });
                ui.add_space(10.0);
                widgets::form(ui, "playlist-form", |f| {
                    f.row("File", |ui| {
                        if dialogs::path_field_committed(
                            ui,
                            &mut self.services.playlist_file,
                            "playlist.csv",
                            330.0,
                            || {
                                dialogs::choose_save_file(
                                    "Playlist File",
                                    "CSV",
                                    &["csv"],
                                    "playlist.csv",
                                )
                            },
                        ) {
                            cfg.file = optional_path(&self.services.playlist_file);
                        }
                    });
                    f.row("Count a track after", |ui| {
                        committed_drag(
                            ui,
                            &mut self.services.min_play_seconds,
                            &mut cfg.min_play_seconds,
                            0..=600,
                            " s",
                        )
                    });
                });
                ui.add_space(6.0);
                widgets::toggle_row(
                    ui,
                    "Only the tempo master",
                    "Ignore tracks playing on other decks.",
                    &mut cfg.master_only,
                );
                widgets::toggle_row(
                    ui,
                    "Append to the existing file",
                    "Otherwise the file is replaced when writing starts.",
                    &mut cfg.append,
                );
            });
            apply_playlist(&self.app, cfg);
        });
    }
}

/// Save changed playlist writer settings. Changing anything about the file
/// restarts the writer so it takes effect.
pub(super) fn apply_playlist(app: &App, cfg: crate::config::PlaylistConfig) {
    let current = app.settings.read().playlist.clone();
    if cfg == current {
        return;
    }
    let restart = cfg.enabled != current.enabled
        || (cfg.enabled
            && (cfg.file != current.file
                || cfg.append != current.append
                || cfg.master_only != current.master_only
                || cfg.min_play_seconds != current.min_play_seconds));
    if restart && current.enabled {
        app.settings.write().playlist.enabled = false;
        app.apply_services();
    }
    app.settings.write().playlist = cfg;
    if restart {
        app.apply_services();
    }
}

fn big_number(ui: &mut Ui, label: &str, value: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        widgets::caption(ui, label);
        ui.label(
            RichText::new(value)
                .font(theme::mono_font(24.0))
                .color(pal::TEXT),
        );
    });
}

fn sync_help(mode: SyncMode) -> &'static str {
    match mode {
        SyncMode::Off => "Link is connected but nothing is synced.",
        SyncMode::Manual => "Triggers set to send Link control Link's tempo while they are active.",
        SyncMode::Passive => "Ableton Link can follow the DJ Link tempo master.",
        SyncMode::Full => {
            "Link and the players can follow each other; Link can become tempo master."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::commit_number;

    #[test]
    fn holds_a_number_while_it_is_edited() {
        let mut port = 17081_u16;
        assert_eq!(commit_number(true, 17, &mut port), Some(17));
        assert_eq!(port, 17081, "a partial edit must not reach the setting");
        assert_eq!(commit_number(true, 1708, &mut port), Some(1708));
        assert_eq!(port, 17081);
    }

    #[test]
    fn stores_the_number_once_the_edit_ends() {
        let mut seconds = 10_u64;
        assert_eq!(commit_number(false, 30, &mut seconds), None);
        assert_eq!(seconds, 30);
        // With nothing being edited the setting is just read back unchanged.
        assert_eq!(commit_number(false, seconds, &mut seconds), None);
        assert_eq!(seconds, 30);
    }
}
