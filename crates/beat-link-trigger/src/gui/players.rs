//! The Players pages: remote control of real CDJs (load a track, send player
//! settings) and the Opus Quad's metadata archives.

use super::theme::{self, pal};
use super::widgets::{self, Segment};
use super::{dialogs, Gui};
use crate::app::{App, OnlineState};
use beat_link::archive::{ArchiveDatabase, ARCHIVE_EXTENSION, OPUS_USB_SLOTS};
use beat_link::packets::{TrackSourceSlot, TrackType};
use beat_link::player_settings::{PlayerSettings, SETTINGS};
use eframe::egui::{self, vec2, RichText, Ui};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

/// What to load where.
pub struct LoadTrackState {
    pub target: u8,
    source_player: u8,
    slot: TrackSourceSlot,
    rekordbox_id: u32,
}

/// A metadata archive being created in the background.
struct ArchiveJob {
    output: PathBuf,
    done: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    result: Arc<parking_lot::Mutex<Option<Result<(), String>>>>,
}

impl ArchiveJob {
    fn start(media: PathBuf, output: PathBuf) -> ArchiveJob {
        let job = ArchiveJob {
            output: output.clone(),
            done: Arc::new(AtomicU64::new(0)),
            total: Arc::new(AtomicU64::new(0)),
            cancel: Arc::new(AtomicBool::new(false)),
            result: Arc::new(parking_lot::Mutex::new(None)),
        };
        let (done, total, cancel, result) = (
            job.done.clone(),
            job.total.clone(),
            job.cancel.clone(),
            job.result.clone(),
        );
        std::thread::Builder::new()
            .name("Creating metadata archive".into())
            .spawn(move || {
                let r = beat_link::archive::create_archive(&media, &output, |d, t| {
                    done.store(d, Ordering::Relaxed);
                    total.store(t, Ordering::Relaxed);
                    !cancel.load(Ordering::Relaxed)
                });
                *result.lock() = Some(r.map_err(|e| e.to_string()));
            })
            .map(|_| ())
            .unwrap_or_else(|e| *job.result.lock() = Some(Err(format!("unable to start: {e}"))));
        job
    }
}

/// What the Opus Quad archives page is editing.
struct ArchivesState {
    paths: [String; 3],
    key: String,
    remember_key: bool,
    media: String,
    output: String,
    job: Option<ArchiveJob>,
}

/// State for the Players pages.
pub struct PlayersState {
    pub load_track: LoadTrackState,
    pub settings_target: u8,
    pub player_settings: PlayerSettings,
    archives: ArchivesState,
}

impl PlayersState {
    pub fn new(app: &App) -> Self {
        let attached = app.settings.read().metadata_archives.clone();
        let path = |slot: u8| {
            attached
                .get(&slot)
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        };
        PlayersState {
            load_track: LoadTrackState {
                target: 1,
                source_player: 1,
                slot: TrackSourceSlot::UsbSlot,
                rekordbox_id: 1,
            },
            settings_target: 1,
            player_settings: PlayerSettings::default(),
            archives: ArchivesState {
                paths: [path(1), path(2), path(3)],
                key: String::new(),
                remember_key: true,
                media: String::new(),
                output: String::new(),
                job: None,
            },
        }
    }
}

const SLOTS: [(TrackSourceSlot, &str); 5] = [
    (TrackSourceSlot::UsbSlot, "USB"),
    (TrackSourceSlot::SdSlot, "SD"),
    (TrackSourceSlot::Usb2Slot, "USB 2"),
    (TrackSourceSlot::CdSlot, "CD"),
    (TrackSourceSlot::Collection, "rekordbox"),
];

/// Deck-colored segments for choosing a player.
fn deck_segments(numbers: &[u8]) -> Vec<Segment<'static, u8>> {
    const LABELS: [&str; 6] = ["1", "2", "3", "4", "5", "6"];
    numbers
        .iter()
        .map(|n| {
            Segment::new(*n, LABELS[usize::from(n.clamp(&1, &6) - 1)]).color(theme::deck_color(*n))
        })
        .collect()
}

impl Gui {
    pub(super) fn remote_page(&mut self, ui: &mut Ui) {
        widgets::page_title(
            ui,
            "Player Remote",
            "Load tracks and settings onto CDJs over the network.",
        );
        ui.add_space(10.0);
        let online = self.app.is_online();
        if !online {
            ui.horizontal(|ui| {
                ui.label(RichText::new("⚠").color(pal::WARN));
                widgets::hint(ui, "Go online to send commands to players. Virtual decks cannot be controlled remotely.");
                match self.app.online_state() {
                    OnlineState::Connecting => {
                        ui.label(RichText::new("Connecting…").color(pal::WARN));
                    }
                    state => {
                        let label = if state == OnlineState::Failed { "Reconnect" } else { "Go Online" };
                        if ui.small_button(label).clicked() {
                            self.connect();
                        }
                    }
                }
            });
            ui.add_space(6.0);
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            let width = ui.available_width().min(720.0);
            ui.allocate_ui(vec2(width, 0.0), |ui| {
                ui.set_width(width);
                ui.add_enabled_ui(online, |ui| {
                    self.load_track_group(ui);
                    self.load_settings_group(ui);
                });
            });
        });
    }

    fn load_track_group(&mut self, ui: &mut Ui) {
        // Decks with loaded tracks, to copy a track reference from.
        let sources: Vec<(u8, String, u8, TrackSourceSlot, u32)> = self
            .app
            .devices()
            .into_iter()
            .filter(|d| d.name != "Simulated CDJ")
            .filter_map(|d| {
                let s = d.status.as_ref()?;
                if s.track_type == TrackType::NoTrack || s.rekordbox_id == 0 {
                    return None;
                }
                let title = d
                    .track
                    .as_ref()
                    .and_then(|t| t.metadata.as_ref())
                    .map(|m| m.title.clone())
                    .unwrap_or_else(|| format!("rekordbox ID {}", s.rekordbox_id));
                Some((
                    d.number,
                    title,
                    s.track_source_player,
                    s.track_source_slot,
                    s.rekordbox_id,
                ))
            })
            .collect();
        widgets::group(ui, "Load a track", |ui| {
            let lt = &mut self.players.load_track;
            widgets::form(ui, "load-track-form", |f| {
                f.row("Onto deck", |ui| {
                    widgets::segmented(
                        ui,
                        "lt-target",
                        &mut lt.target,
                        &deck_segments(&[1, 2, 3, 4, 5, 6]),
                    );
                });
                if !sources.is_empty() {
                    f.row("Same as", |ui| {
                        for (n, title, player, slot, id) in &sources {
                            if ui
                                .button(format!("Deck {n}: {}", super::truncate(title, 28)))
                                .on_hover_text("Use the track loaded on this deck")
                                .clicked()
                            {
                                lt.source_player = *player;
                                lt.slot = *slot;
                                lt.rekordbox_id = *id;
                            }
                        }
                    });
                }
                f.row("From player", |ui| {
                    ui.add(egui::DragValue::new(&mut lt.source_player).range(1..=32));
                    widgets::hint(ui, "the player whose media holds the track");
                });
                f.row("Media", |ui| {
                    let segs: Vec<Segment<TrackSourceSlot>> =
                        SLOTS.iter().map(|(s, l)| Segment::new(*s, l)).collect();
                    widgets::segmented(ui, "lt-slot", &mut lt.slot, &segs);
                });
                f.row("rekordbox ID", |ui| {
                    ui.add(egui::DragValue::new(&mut lt.rekordbox_id).range(1..=u32::MAX));
                });
            });
            ui.add_space(10.0);
            let (target, id, player, slot) =
                (lt.target, lt.rekordbox_id, lt.source_player, lt.slot);
            ui.horizontal(|ui| {
                if widgets::primary_button(ui, format!("Load onto Deck {target}")).clicked() {
                    let r = self.app.link.virtual_cdj.send_load_track_command(target, id, player, slot, TrackType::Rekordbox);
                    match r {
                        Ok(()) => self.info(format!("Asked deck {target} to load track {id}.")),
                        Err(e) => self.err(format!("Unable to load the track: {e}")),
                    }
                }
                widgets::hint(ui, "Browsing the players' menus is not available yet; copy from a deck or enter the ID.");
            });
        });
    }

    fn load_settings_group(&mut self, ui: &mut Ui) {
        widgets::group(ui, "Send player settings", |ui| {
            widgets::hint(ui, "Apply these My Settings preferences to a player, as rekordbox does when you insert media.");
            ui.add_space(8.0);
            self.presets_row(ui);
            ui.add_space(8.0);
            widgets::form(ui, "player-settings-form", |f| {
                f.row("Deck", |ui| {
                    widgets::segmented(
                        ui,
                        "ps-target",
                        &mut self.players.settings_target,
                        &deck_segments(&[1, 2, 3, 4, 5, 6]),
                    );
                });
                for spec in SETTINGS {
                    f.row(spec.label, |ui| {
                        let mut current = self
                            .players
                            .player_settings
                            .values
                            .get(spec.key)
                            .cloned()
                            .unwrap_or_default();
                        if spec.choices.len() <= 4 {
                            let mut index = spec
                                .choices
                                .iter()
                                .position(|(l, _)| *l == current)
                                .unwrap_or(spec.default);
                            let segs: Vec<Segment<usize>> = spec
                                .choices
                                .iter()
                                .enumerate()
                                .map(|(i, (l, _))| Segment::new(i, l))
                                .collect();
                            if widgets::segmented_sized(
                                ui,
                                ("ps", spec.key),
                                &mut index,
                                &segs,
                                22.0,
                            ) {
                                current = spec.choices[index].0.to_string();
                            }
                        } else {
                            egui::ComboBox::from_id_salt(("ps", spec.key))
                                .selected_text(&current)
                                .width(160.0)
                                .show_ui(ui, |ui| {
                                    for (label, _) in spec.choices {
                                        ui.selectable_value(
                                            &mut current,
                                            label.to_string(),
                                            *label,
                                        );
                                    }
                                });
                        }
                        self.players.player_settings.set(spec.key, &current);
                    });
                }
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let target = self.players.settings_target;
                if widgets::primary_button(ui, format!("Send to Deck {target}")).clicked() {
                    // Through the presets, so the CDJ Screens window can say which preset went where.
                    let settings = self.players.player_settings.clone();
                    self.send_player_settings(target, &settings);
                }
                if ui.button("Reset to Defaults").clicked() {
                    self.players.player_settings = PlayerSettings::default();
                }
            });
        });
    }

    pub(super) fn archives_page(&mut self, ui: &mut Ui) {
        widgets::page_title(ui, "Opus Quad Archives", "The Opus Quad cannot share track metadata, so it comes from archives of the USB media in each slot.");
        ui.add_space(6.0);
        match self.app.compatibility_mode() {
            Some(mode) if mode.is_opus() => widgets::hint(
                ui,
                format!("Online with an Opus Quad in {} mode.", mode.description()),
            ),
            Some(mode) => widgets::hint(
                ui,
                format!(
                    "Online in {} mode; archives are only used with an Opus Quad.",
                    mode.description()
                ),
            ),
            None => widgets::hint(
                ui,
                "Offline. Archives are used when an Opus Quad is on the network.",
            ),
        };
        ui.add_space(8.0);
        let mut message: Option<Result<String, String>> = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            let width = ui.available_width().min(860.0);
            ui.allocate_ui(vec2(width, 0.0), |ui| {
                ui.set_width(width);
                self.archive_slots(ui, &mut message);
                self.database_key_group(ui, &mut message);
                self.create_archive_group(ui, &mut message);
            });
        });
        match message {
            Some(Ok(m)) => self.ok(m),
            Some(Err(m)) => self.err(m),
            None => {}
        }
    }

    fn archive_slots(&mut self, ui: &mut Ui, message: &mut Option<Result<String, String>>) {
        widgets::caption(ui, "USB slots");
        ui.add_space(2.0);
        let archives = self.app.archives();
        ui.columns(usize::from(OPUS_USB_SLOTS), |cols| {
            for slot in 1..=OPUS_USB_SLOTS {
                let ui = &mut cols[usize::from(slot - 1)];
                let i = usize::from(slot - 1);
                let info = archives.info(slot);
                widgets::card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        widgets::deck_tile(ui, slot, 22.0);
                        ui.label(
                            RichText::new(format!("USB {slot}"))
                                .size(15.0)
                                .color(pal::TEXT),
                        );
                    });
                    ui.add_space(6.0);
                    match &info {
                        Some(info) => {
                            let kind = match info.database {
                                ArchiveDatabase::DeviceSql => "export.pdb",
                                ArchiveDatabase::DeviceLibraryPlus => "Device Library Plus",
                            };
                            ui.label(
                                RichText::new(
                                    info.path
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_default(),
                                )
                                .color(pal::TEXT),
                            )
                            .on_hover_text(info.path.display().to_string());
                            widgets::hint(ui, format!("{} tracks · {kind}", info.track_count));
                            widgets::hint(
                                ui,
                                format!("{} identifiable by phrase analysis", info.pssi_indexed),
                            );
                        }
                        None => {
                            ui.label(RichText::new("Empty").color(pal::TEXT_DIM));
                            widgets::hint(ui, "No archive attached.");
                        }
                    }
                    ui.add_space(8.0);
                    let width = ui.available_width() - 70.0;
                    dialogs::path_field(
                        ui,
                        &mut self.players.archives.paths[i],
                        "archive.blm",
                        width,
                        || {
                            dialogs::choose_file(
                                "Metadata Archive",
                                "Metadata archive",
                                &[ARCHIVE_EXTENSION],
                            )
                        },
                    );
                    ui.horizontal(|ui| {
                        let path = self.players.archives.paths[i].trim().to_string();
                        if ui
                            .add_enabled(
                                !path.is_empty(),
                                egui::Button::new(if info.is_some() {
                                    "Replace"
                                } else {
                                    "Attach"
                                }),
                            )
                            .clicked()
                        {
                            let path = PathBuf::from(path);
                            *message = Some(match self.app.attach_archive(slot, &path) {
                                Ok(info) => Ok(format!(
                                    "Attached {} to USB {slot} ({} tracks).",
                                    dialogs::short_path(&path),
                                    info.track_count
                                )),
                                Err(e) => Err(format!(
                                    "Unable to attach {}: {e}",
                                    dialogs::short_path(&path)
                                )),
                            });
                        }
                        if ui
                            .add_enabled(
                                info.is_some(),
                                egui::Button::new(RichText::new("Remove").color(pal::ERR)),
                            )
                            .clicked()
                        {
                            self.app.detach_archive(slot);
                            *message = Some(Ok(format!("Removed the archive from USB {slot}.")));
                        }
                    });
                });
            }
        });
    }

    fn database_key_group(&mut self, ui: &mut Ui, message: &mut Option<Result<String, String>>) {
        widgets::group(ui, "Device Library Plus", |ui| {
            if !beat_link::MetadataArchives::device_library_plus_supported() {
                widgets::hint(
                    ui,
                    "This build was made without Device Library Plus (SQLCipher) support.",
                );
                return;
            }
            let has_key = self.app.has_database_key();
            ui.horizontal(|ui| {
                widgets::led(
                    ui,
                    pal::OK.get(),
                    if has_key {
                        widgets::Led::Lit
                    } else {
                        widgets::Led::Off
                    },
                    12.0,
                );
                ui.label(
                    RichText::new(if has_key {
                        "A database key is set"
                    } else {
                        "No database key"
                    })
                    .color(pal::TEXT),
                );
            });
            widgets::hint(
                ui,
                "With the key for exportLibrary.db databases, archives are read from them and the Opus Quad is used without rekordbox lighting mode, from the next time you go online.",
            );
            ui.add_space(8.0);
            let a = &mut self.players.archives;
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut a.key)
                        .password(true)
                        .hint_text("Database key")
                        .desired_width(260.0),
                );
                ui.checkbox(&mut a.remember_key, "Remember");
                if ui
                    .add_enabled(!a.key.trim().is_empty(), egui::Button::new("Set Key"))
                    .clicked()
                {
                    let key = std::mem::take(&mut a.key);
                    *message = Some(match self.app.set_database_key(Some(key), a.remember_key) {
                        Ok(()) => Ok("Database key set.".to_string()),
                        Err(e) => Err(format!("Unable to store the database key: {e}")),
                    });
                }
                if ui
                    .add_enabled(has_key, egui::Button::new("Forget Key"))
                    .clicked()
                {
                    *message = Some(match self.app.set_database_key(None, true) {
                        Ok(()) => Ok("Database key forgotten.".to_string()),
                        Err(e) => Err(format!("Unable to remove the stored key: {e}")),
                    });
                }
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
        });
    }

    fn create_archive_group(&mut self, ui: &mut Ui, message: &mut Option<Result<String, String>>) {
        widgets::group(ui, "Create an archive", |ui| {
            widgets::hint(ui, "Make an archive from each rekordbox USB, then attach it to the slot the USB goes in.");
            ui.add_space(8.0);
            let a = &mut self.players.archives;
            let busy = a.job.is_some();
            ui.add_enabled_ui(!busy, |ui| {
                widgets::form(ui, "create-archive", |f| {
                    f.row("USB media", |ui| {
                        if dialogs::path_field(
                            ui,
                            &mut a.media,
                            "Mounted USB, or its PIONEER folder",
                            360.0,
                            || dialogs::choose_folder("rekordbox USB Media"),
                        ) && a.output.trim().is_empty()
                        {
                            let name = PathBuf::from(a.media.trim())
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "usb".into());
                            if let Some(home) = std::env::var_os("HOME") {
                                a.output = PathBuf::from(home)
                                    .join(format!("{name}.{ARCHIVE_EXTENSION}"))
                                    .display()
                                    .to_string();
                            }
                        }
                    });
                    f.row("Save as", |ui| {
                        dialogs::path_field(
                            ui,
                            &mut a.output,
                            "Where to write the .blm file",
                            360.0,
                            || {
                                dialogs::choose_save_file(
                                    "Save Metadata Archive",
                                    "Metadata archive",
                                    &[ARCHIVE_EXTENSION],
                                    "usb.blm",
                                )
                            },
                        );
                    });
                });
            });
            ui.add_space(8.0);
            let mut finished = None;
            if let Some(job) = &a.job {
                let (done, total) = (
                    job.done.load(Ordering::Relaxed),
                    job.total.load(Ordering::Relaxed),
                );
                let fraction = if total == 0 {
                    0.0
                } else {
                    done as f32 / total as f32
                };
                ui.horizontal(|ui| {
                    ui.add(
                        egui::ProgressBar::new(fraction)
                            .desired_width(360.0)
                            .text(format!(
                                "{:.1} of {:.1} MB",
                                done as f64 / 1_048_576.0,
                                total as f64 / 1_048_576.0
                            )),
                    );
                    if ui.button("Cancel").clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                });
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
                if let Some(result) = job.result.lock().take() {
                    finished = Some((job.output.clone(), result));
                }
            } else if ui
                .add_enabled(
                    !a.media.trim().is_empty() && !a.output.trim().is_empty(),
                    egui::Button::new(RichText::new("Create Archive").color(egui::Color32::WHITE))
                        .fill(pal::ACCENT)
                        .min_size(vec2(0.0, 26.0)),
                )
                .clicked()
            {
                let mut output = PathBuf::from(a.output.trim());
                if output.extension().is_none() {
                    output.set_extension(ARCHIVE_EXTENSION);
                }
                a.job = Some(ArchiveJob::start(PathBuf::from(a.media.trim()), output));
            }
            if let Some((output, result)) = finished {
                a.job = None;
                *message = Some(match result {
                    Ok(()) => {
                        if let Some(empty) = a.paths.iter_mut().find(|p| p.trim().is_empty()) {
                            *empty = output.display().to_string();
                        }
                        Ok(format!(
                            "Created {}. Attach it to the slot its USB goes in.",
                            dialogs::short_path(&output)
                        ))
                    }
                    Err(e) => Err(format!("Unable to create the archive: {e}")),
                });
            }
        });
    }
}
