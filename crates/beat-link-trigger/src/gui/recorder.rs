//! The Set Recorder page: record the mix from an audio input to WAV, AIFF, FLAC or
//! MP3, with level meters to find the right input channels before the set and to
//! watch them during it, and the tracklist as it grows.

use super::theme::{self, pal};
use super::widgets::{self, Led, Segment};
use super::{dialogs, services, Gui};
use crate::recorder::tracklist::format_timestamp;
use crate::recorder::{
    AudioFormat, InputDevice, Levels, Recorder, RecorderConfig, RecorderStatus, MP3_BITRATES,
};
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, RichText, Sense, Stroke, Ui};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The bottom of the meters' scale, in dBFS.
const METER_FLOOR_DB: f32 = -60.0;
/// How fast the meters fall back, in dB per second.
const METER_FALL_DB_PER_SEC: f32 = 24.0;
/// How long a peak marker stays put.
const PEAK_HOLD: Duration = Duration::from_millis(1500);
/// How long the clip light stays lit after a sample at full scale.
const CLIP_HOLD: Duration = Duration::from_secs(3);
/// Silence longer than this gets a warning.
const SILENCE_WARNING_SECS: f64 = 5.0;
/// Peaks above this (about -100 dBFS) mean the input is delivering a signal.
const SIGNAL_FLOOR: f32 = 1.0e-5;
/// How often the meters redraw while the input is open.
const METER_FRAME: Duration = Duration::from_millis(33);
/// The meters' colored zones: green, then yellow from -12 dB, red from -3 dB.
const ZONES: [(f32, f32, theme::Token); 3] = [
    (METER_FLOOR_DB, -12.0, pal::OK),
    (
        -12.0,
        -3.0,
        theme::Token::new(pal::DOWNBEAT_SOLID, pal::DOWNBEAT_SOLID),
    ),
    (-3.0, 0.0, pal::ERR),
];
/// The labelled points on the meters' scale.
const SCALE: [f32; 7] = [-48.0, -36.0, -24.0, -12.0, -6.0, -3.0, 0.0];

/// The page's own state (the settings themselves live in `Settings::recorder`).
#[derive(Default)]
pub(super) struct RecorderState {
    /// The audio inputs: listed when the page is first shown, and on Refresh.
    devices: Option<Result<Vec<InputDevice>, String>>,
    /// The folder field's text, once loaded from the settings.
    folder: Option<String>,
    meters: Meters,
    levels: Option<Levels>,
}

/// What the page's buttons asked for, carried out once the page is drawn.
enum Action {
    Start,
    Stop,
    CheckLevels(bool),
    RefreshInputs,
    Reveal(PathBuf),
    Open(PathBuf),
}

/// Meter ballistics: instant rise, steady fall, held peaks and a clip light.
struct Meters {
    level_db: [f32; 2],
    peak_db: [f32; 2],
    peak_at: [Option<Instant>; 2],
    updated: Option<Instant>,
    clipped: u64,
    clip_at: Option<Instant>,
    /// Whether any signal has arrived since the input was opened.
    heard: bool,
}

impl Default for Meters {
    fn default() -> Self {
        Meters {
            level_db: [METER_FLOOR_DB; 2],
            peak_db: [METER_FLOOR_DB; 2],
            peak_at: [None; 2],
            updated: None,
            clipped: 0,
            clip_at: None,
            heard: false,
        }
    }
}

impl Meters {
    fn update(&mut self, levels: &Levels, now: Instant) {
        let elapsed = self
            .updated
            .map_or(0.0, |t| now.duration_since(t).as_secs_f32());
        self.updated = Some(now);
        for c in 0..2 {
            let db = to_db(levels.peaks[c]);
            self.level_db[c] = db.max(self.level_db[c] - METER_FALL_DB_PER_SEC * elapsed);
            let expired = self.peak_at[c].map_or(true, |t| now.duration_since(t) > PEAK_HOLD);
            if db >= self.peak_db[c] || expired {
                self.peak_db[c] = db;
                self.peak_at[c] = Some(now);
            }
        }
        // The count starts again with each new input, so compare with the last value seen.
        if levels.clipped > self.clipped {
            self.clip_at = Some(now);
        }
        self.clipped = levels.clipped;
        self.heard |= levels.peaks.iter().any(|p| *p > SIGNAL_FLOOR);
    }

    fn clipping(&self, now: Instant) -> bool {
        self.clip_at
            .is_some_and(|t| now.duration_since(t) < CLIP_HOLD)
    }
}

fn to_db(level: f32) -> f32 {
    if level > 0.0 {
        (20.0 * level.log10()).clamp(METER_FLOOR_DB, 0.0)
    } else {
        METER_FLOOR_DB
    }
}

impl Gui {
    pub(super) fn recorder_page(&mut self, ui: &mut Ui) {
        widgets::page_title(
            ui,
            "Set Recorder",
            "Record the mix to WAV, AIFF, FLAC or MP3, with a tracklist of every track played: when, on which deck, and which USB or device it came from.",
        );
        ui.add_space(12.0);
        let status = self.app.recorder.status();
        self.update_meters(ui, &status);
        let state = &mut self.recorder;
        if state.devices.is_none() {
            state.devices = Some(Recorder::input_devices());
        }
        let mut cfg = self.app.settings.read().recorder.clone();
        let mut folder = state.folder.take().unwrap_or_else(|| {
            cfg.folder
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        });
        let mut actions = Vec::new();
        services::column(ui, |ui| {
            state.status_group(ui, &status, &cfg, &mut actions);
            ui.add_enabled_ui(!status.recording, |ui| {
                state.input_group(ui, &mut cfg, &mut actions);
                state.file_group(ui, &mut cfg, &mut folder);
            });
            state.tracklist_group(ui, &status, &mut cfg);
        });
        state.folder = Some(folder);
        self.apply_recorder_settings(cfg, status.monitoring, &mut actions);
        for action in actions {
            self.perform_recorder_action(action);
        }
    }

    fn update_meters(&mut self, ui: &Ui, status: &RecorderStatus) {
        let state = &mut self.recorder;
        match self
            .app
            .recorder
            .levels()
            .filter(|_| status.recording || status.monitoring)
        {
            Some(levels) => {
                state.meters.update(&levels, Instant::now());
                state.levels = Some(levels);
                ui.ctx().request_repaint_after(METER_FRAME);
            }
            None => {
                state.meters = Meters::default();
                state.levels = None;
            }
        }
    }

    /// Save recorder settings changed elsewhere (the Settings window), as this
    /// page would, and have the page reload its folder field from them.
    pub(super) fn save_recorder_settings(&mut self, cfg: RecorderConfig) {
        if cfg.folder != self.app.settings.read().recorder.folder {
            self.recorder.folder = None;
        }
        let monitoring = self.app.recorder.status().monitoring;
        let mut actions = Vec::new();
        self.apply_recorder_settings(cfg, monitoring, &mut actions);
        for action in actions {
            self.perform_recorder_action(action);
        }
    }

    /// Save changed settings; reopen the input being checked if it changed.
    fn apply_recorder_settings(
        &mut self,
        cfg: RecorderConfig,
        monitoring: bool,
        actions: &mut Vec<Action>,
    ) {
        let current = self.app.settings.read().recorder.clone();
        if cfg == current {
            return;
        }
        let input_changed = cfg.device != current.device
            || cfg.first_channel != current.first_channel
            || cfg.stereo != current.stereo
            || cfg.sample_rate != current.sample_rate
            || (cfg.format == AudioFormat::Mp3) != (current.format == AudioFormat::Mp3);
        self.app.settings.write().recorder = cfg;
        if input_changed && monitoring {
            actions.push(Action::CheckLevels(true));
        }
    }

    fn perform_recorder_action(&mut self, action: Action) {
        match action {
            Action::Start => match self.app.start_recording() {
                Ok(path) => self.ok(format!("Recording to {}", dialogs::short_path(&path))),
                Err(e) => self.err(e),
            },
            Action::Stop => match self.app.stop_recording() {
                Some(r) if r.error.is_some() => self.err(r.error.unwrap_or_default()),
                Some(r) => self.ok(format!(
                    "Recorded {} ({} track{}).",
                    format_timestamp(r.length_secs),
                    r.tracks,
                    if r.tracks == 1 { "" } else { "s" }
                )),
                None => {}
            },
            Action::CheckLevels(true) => {
                let cfg = self.app.settings.read().recorder.clone();
                if let Err(e) = self.app.recorder.start_monitor(&cfg) {
                    self.err(e);
                }
            }
            Action::CheckLevels(false) => self.app.recorder.stop_monitor(),
            Action::RefreshInputs => self.recorder.devices = Some(Recorder::input_devices()),
            Action::Reveal(path) => {
                if let Err(e) = reveal(&path) {
                    self.err(format!(
                        "Unable to show {}: {e}",
                        dialogs::short_path(&path)
                    ));
                }
            }
            Action::Open(path) => {
                if let Err(e) = open(&path) {
                    self.err(format!(
                        "Unable to open {}: {e}",
                        dialogs::short_path(&path)
                    ));
                }
            }
        }
    }
}

impl RecorderState {
    fn devices(&self) -> &[InputDevice] {
        match &self.devices {
            Some(Ok(devices)) => devices,
            _ => &[],
        }
    }

    /// The configured input, if it is connected.
    fn device(&self, cfg: &RecorderConfig) -> Option<&InputDevice> {
        let devices = self.devices();
        match &cfg.device {
            None => devices.iter().find(|d| d.is_default),
            Some(name) => devices
                .iter()
                .find(|d| d.name == *name)
                .or_else(|| devices.iter().find(|d| d.name.eq_ignore_ascii_case(name))),
        }
    }

    fn status_group(
        &self,
        ui: &mut Ui,
        status: &RecorderStatus,
        cfg: &RecorderConfig,
        actions: &mut Vec<Action>,
    ) {
        widgets::group(ui, "Recording", |ui| {
            ui.horizontal(|ui| {
                widgets::led(
                    ui,
                    pal::ON_AIR,
                    if status.recording { Led::Lit } else { Led::Off },
                    14.0,
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    if status.recording {
                        ui.label(
                            RichText::new(format_timestamp(status.elapsed_secs))
                                .font(theme::mono_font(26.0))
                                .color(pal::TEXT),
                        );
                        widgets::hint(ui, format!("{} · {}", status.input, status.format));
                    } else {
                        let title = if status.monitoring {
                            "Checking levels (not recording)"
                        } else {
                            "Ready to record"
                        };
                        ui.label(RichText::new(title).size(16.0).color(pal::TEXT_DIM));
                        widgets::hint(
                            ui,
                            format!(
                                "From {} to {}",
                                input_label(cfg),
                                cfg.effective_folder().display()
                            ),
                        );
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if status.recording {
                        if widgets::danger_button(ui, "Stop Recording").clicked() {
                            actions.push(Action::Stop);
                        }
                        return;
                    }
                    if widgets::primary_button(ui, "Start Recording").clicked() {
                        actions.push(Action::Start);
                    }
                    let label = if status.monitoring {
                        "Stop Checking"
                    } else {
                        "Check Levels"
                    };
                    if ui
                        .button(label)
                        .on_hover_text("Open the input to see its levels, without recording")
                        .clicked()
                    {
                        actions.push(Action::CheckLevels(!status.monitoring));
                    }
                });
            });
            if let Some(levels) = &self.levels {
                ui.add_space(12.0);
                self.meters_ui(ui, levels, cfg);
            }
            warnings(ui, status, self.levels.as_ref(), self.meters.heard);
            if status.recording {
                ui.add_space(8.0);
                recording_details(ui, status, actions);
            } else if let Some(last) = &status.last_recording {
                ui.add_space(8.0);
                last_recording(ui, last, actions);
            }
        });
    }

    fn meters_ui(&self, ui: &mut Ui, levels: &Levels, cfg: &RecorderConfig) {
        let width = (ui.available_width() - 80.0).max(120.0);
        let channels = usize::from(levels.channels.clamp(1, 2));
        for c in 0..channels {
            let label = (cfg.first_channel as usize + c).to_string();
            meter_bar(
                ui,
                &label,
                self.meters.level_db[c],
                self.meters.peak_db[c],
                width,
            );
        }
        ui.horizontal(|ui| {
            ui.add_space(22.0);
            meter_scale(ui, width);
            if self.meters.clipping(Instant::now()) {
                widgets::pill(ui, "CLIP", Color32::WHITE, pal::ERR.get()).on_hover_text(
                    "The input reached full scale: turn the level down to avoid distortion.",
                );
            }
        });
    }

    fn input_group(&self, ui: &mut Ui, cfg: &mut RecorderConfig, actions: &mut Vec<Action>) {
        widgets::group(ui, "Input", |ui| {
            let device = self.device(cfg).cloned();
            widgets::form(ui, "recorder-input", |f| {
                f.row("Audio input", |ui| {
                    self.device_menu(ui, cfg);
                    if ui
                        .button("Refresh")
                        .on_hover_text("List the audio inputs again")
                        .clicked()
                    {
                        actions.push(Action::RefreshInputs);
                    }
                });
                f.row("Channels", |ui| channel_controls(ui, cfg, device.as_ref()));
                f.row("Sample rate", |ui| rate_menu(ui, cfg, device.as_ref()));
            });
            if let Some(Err(e)) = &self.devices {
                ui.label(RichText::new(e).color(pal::ERR));
            }
            widgets::hint(ui, "Mixers send several signals over USB: use Check Levels to find the channels that carry the master or record output.");
        });
    }

    fn device_menu(&self, ui: &mut Ui, cfg: &mut RecorderConfig) {
        let default_name = self
            .devices()
            .iter()
            .find(|d| d.is_default)
            .map(|d| d.name.as_str());
        let default_label = default_name.map_or("System default".to_string(), |n| {
            format!("System default ({n})")
        });
        let shown = match &cfg.device {
            Some(name) if self.device(cfg).is_none() => format!("{name} (not connected)"),
            Some(name) => name.clone(),
            None => default_label.clone(),
        };
        egui::ComboBox::from_id_salt("recorder-device")
            .width(280.0)
            .selected_text(shown)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut cfg.device, None, default_label);
                for d in self.devices() {
                    let label = format!(
                        "{} ({} channel{})",
                        d.name,
                        d.channels,
                        if d.channels == 1 { "" } else { "s" }
                    );
                    ui.selectable_value(&mut cfg.device, Some(d.name.clone()), label);
                }
            });
    }

    fn file_group(&self, ui: &mut Ui, cfg: &mut RecorderConfig, folder: &mut String) {
        widgets::group(ui, "File", |ui| {
            widgets::form(ui, "recorder-file", |f| {
                f.row("Folder", |ui| {
                    let default = crate::recorder::default_folder().display().to_string();
                    if dialogs::path_field(ui, folder, &default, 330.0, || {
                        dialogs::choose_folder("Recordings Folder")
                    }) {
                        let text = folder.trim();
                        cfg.folder = (!text.is_empty()).then(|| PathBuf::from(text));
                    }
                });
                f.row("Name", |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut cfg.name)
                            .hint_text("Set")
                            .desired_width(200.0),
                    );
                    let stem = chrono::Local::now().format("%Y-%m-%d %H-%M");
                    let name = if cfg.name.trim().is_empty() {
                        "Set"
                    } else {
                        cfg.name.trim()
                    };
                    widgets::hint(ui, format!("{stem} {name}.{}", cfg.format.extension()));
                });
                f.row("Format", |ui| format_controls(ui, cfg));
            });
            let rate = cfg
                .sample_rate
                .or(self.device(cfg).map(|d| d.default_rate))
                .unwrap_or(48_000);
            widgets::hint(ui, size_hint(cfg, rate));
        });
    }

    fn tracklist_group(&self, ui: &mut Ui, status: &RecorderStatus, cfg: &mut RecorderConfig) {
        widgets::group(ui, "Tracklist", |ui| {
            ui.add_enabled_ui(!status.recording, |ui| {
                widgets::form(ui, "recorder-tracklist", |f| {
                    f.row("Count a track after", |ui| ui.add(egui::DragValue::new(&mut cfg.min_play_seconds).range(0..=600).suffix(" s")));
                });
                ui.add_space(4.0);
                widgets::toggle_row(
                    ui,
                    "Only tracks on the air",
                    "When a DJM mixer reports which channels are on the air, a track counts only while it is. Otherwise any playing track counts.",
                    &mut cfg.on_air_only,
                );
            });
            if status.recording {
                ui.add_space(10.0);
                track_table(ui, status, cfg.min_play_seconds);
            }
        });
    }
}

/// For example "DJM-A9, channels 1-2".
fn input_label(cfg: &RecorderConfig) -> String {
    let device = cfg.device.as_deref().unwrap_or("the default input");
    if cfg.stereo {
        format!(
            "{device}, channels {}-{}",
            cfg.first_channel,
            cfg.first_channel + 1
        )
    } else {
        format!("{device}, channel {}", cfg.first_channel)
    }
}

fn channel_controls(ui: &mut Ui, cfg: &mut RecorderConfig, device: Option<&InputDevice>) {
    let available = device.map_or(2, |d| d.channels.max(1));
    widgets::segmented(
        ui,
        "recorder-stereo",
        &mut cfg.stereo,
        &[Segment::new(true, "Stereo"), Segment::new(false, "Mono")],
    );
    if cfg.stereo && available < 2 {
        cfg.stereo = false;
    }
    let last_first = if cfg.stereo { available - 1 } else { available };
    let mut firsts: Vec<u16> = if cfg.stereo {
        (1..=last_first).step_by(2).collect()
    } else {
        (1..=last_first).collect()
    };
    if !firsts.contains(&cfg.first_channel) {
        firsts.push(cfg.first_channel);
    }
    let stereo = cfg.stereo;
    let label = |first: u16| {
        if stereo {
            format!("{first}-{}", first + 1)
        } else {
            first.to_string()
        }
    };
    egui::ComboBox::from_id_salt("recorder-channels")
        .width(80.0)
        .selected_text(label(cfg.first_channel))
        .show_ui(ui, |ui| {
            for first in firsts {
                ui.selectable_value(&mut cfg.first_channel, first, label(first));
            }
        });
}

fn rate_menu(ui: &mut Ui, cfg: &mut RecorderConfig, device: Option<&InputDevice>) {
    let own = device.map_or("The input's own rate".to_string(), |d| {
        format!("The input's own rate ({})", format_rate(d.default_rate))
    });
    let shown = cfg.sample_rate.map_or(own.clone(), format_rate);
    egui::ComboBox::from_id_salt("recorder-rate")
        .width(200.0)
        .selected_text(shown)
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut cfg.sample_rate, None, own);
            for rate in device.map(|d| d.sample_rates.clone()).unwrap_or_default() {
                ui.selectable_value(&mut cfg.sample_rate, Some(rate), format_rate(rate));
            }
        });
    if cfg.format == AudioFormat::Mp3 && cfg.sample_rate.is_some_and(|r| r > 48_000) {
        widgets::hint(ui, "MP3 is written at 48 kHz.");
    }
}

pub(super) fn format_controls(ui: &mut Ui, cfg: &mut RecorderConfig) {
    let formats = [
        Segment::new(AudioFormat::Wav, "WAV")
            .tooltip("Uncompressed: plays everywhere, including CDJs"),
        Segment::new(AudioFormat::Aiff, "AIFF").tooltip("Uncompressed: Apple's equivalent of WAV"),
        Segment::new(AudioFormat::Flac, "FLAC").tooltip("Lossless, and about half the size of WAV"),
        Segment::new(AudioFormat::Mp3, "MP3").tooltip("Compressed: the smallest files"),
    ];
    widgets::segmented(ui, "recorder-format", &mut cfg.format, &formats);
    if cfg.format.is_lossless() {
        widgets::segmented(
            ui,
            "recorder-bits",
            &mut cfg.bit_depth,
            &[Segment::new(16, "16-bit"), Segment::new(24, "24-bit")],
        );
    } else {
        egui::ComboBox::from_id_salt("recorder-bitrate")
            .width(110.0)
            .selected_text(format!("{} kbit/s", cfg.mp3_bitrate))
            .show_ui(ui, |ui| {
                for rate in MP3_BITRATES {
                    ui.selectable_value(&mut cfg.mp3_bitrate, rate, format!("{rate} kbit/s"));
                }
            });
    }
}

/// How much disk an hour takes, so a long set does not fill the disk by surprise.
fn size_hint(cfg: &RecorderConfig, rate: u32) -> String {
    let channels = u64::from(cfg.channels());
    let pcm = u64::from(rate) * channels * u64::from(cfg.bit_depth / 8) * 3600;
    let (bytes, about) = match cfg.format {
        AudioFormat::Wav | AudioFormat::Aiff => (pcm, ""),
        AudioFormat::Flac => (pcm * 6 / 10, "about "),
        AudioFormat::Mp3 => (u64::from(cfg.mp3_bitrate) * 1000 / 8 * 3600, ""),
    };
    let split = if matches!(cfg.format, AudioFormat::Wav | AudioFormat::Aiff) {
        " Files are split into parts before they reach 4 GB."
    } else {
        ""
    };
    format!("An hour takes {about}{}.{split}", format_size(bytes))
}

fn format_rate(rate: u32) -> String {
    if rate % 1000 == 0 {
        format!("{} kHz", rate / 1000)
    } else {
        format!("{:.1} kHz", f64::from(rate) / 1000.0)
    }
}

fn format_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1_000_000_000 => format!("{:.1} GB", b as f64 / 1e9),
        b if b >= 1_000_000 => format!("{:.0} MB", b as f64 / 1e6),
        b => format!("{:.0} kB", b as f64 / 1e3),
    }
}

/// One channel's meter: a bar in the zone colors with a held peak marker.
fn meter_bar(ui: &mut Ui, label: &str, db: f32, peak: f32, width: f32) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [14.0, 12.0],
            egui::Label::new(RichText::new(label).size(10.5).color(pal::TEXT_FAINT)),
        );
        let (rect, _) = ui.allocate_exact_size(vec2(width, 10.0), Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::same(3), pal::BG_CONTROL);
        let x = |db: f32| {
            rect.left() + rect.width() * ((db - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0)
        };
        for (from, to, color) in ZONES.into_iter().filter(|(from, _, _)| db > *from) {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    pos2(x(from), rect.top()),
                    pos2(x(db.min(to)), rect.bottom()),
                ),
                CornerRadius::ZERO,
                color,
            );
        }
        if peak > METER_FLOOR_DB {
            let color = ZONES
                .iter()
                .find(|(_, to, _)| peak <= *to)
                .map_or(pal::ERR, |z| z.2);
            painter.line_segment(
                [pos2(x(peak), rect.top()), pos2(x(peak), rect.bottom())],
                Stroke::new(2.0_f32, color),
            );
        }
    });
}

fn meter_scale(ui: &mut Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 12.0), Sense::hover());
    let painter = ui.painter();
    for db in SCALE {
        let x = rect.left() + rect.width() * (db - METER_FLOOR_DB) / -METER_FLOOR_DB;
        let align = if db == 0.0 {
            egui::Align2::RIGHT_TOP
        } else {
            egui::Align2::CENTER_TOP
        };
        painter.text(
            pos2(x, rect.top()),
            align,
            format!("{db:.0}"),
            theme::display_font(9.5),
            pal::TEXT_FAINT.get(),
        );
    }
}

/// Problems worth knowing about while the input is open.
fn warnings(ui: &mut Ui, status: &RecorderStatus, levels: Option<&Levels>, heard: bool) {
    let mut warn = |text: String| {
        ui.add_space(6.0);
        ui.add(egui::Label::new(RichText::new(text).color(pal::WARN)).wrap());
    };
    if let Some(e) = &status.monitor_error {
        warn(e.clone());
    }
    let Some(levels) = levels else { return };
    if levels.silent_secs >= SILENCE_WARNING_SECS {
        let permission = if cfg!(target_os = "macos") && !heard {
            " If the meters never move, macOS may be keeping the input from Beat Link Trigger: allow it in System Settings → Privacy & Security → Microphone, then try again."
        } else {
            ""
        };
        warn(format!(
            "No signal for {:.0} s. Check the input and its channels.{permission}",
            levels.silent_secs
        ));
    }
    if levels.skipped_secs > 0.0 {
        warn(format!(
            "The input has skipped {:.1} s of audio, recorded as silence so the tracklist stays in time. This usually means the USB connection is struggling: try another cable or port, avoid hubs, and close other apps using the interface.",
            levels.skipped_secs
        ));
    }
    if status.lost_secs > 0.0 {
        warn(format!(
            "The computer fell behind: {:.1} s of audio was replaced with silence.",
            status.lost_secs
        ));
    }
}

fn recording_details(ui: &mut Ui, status: &RecorderStatus, actions: &mut Vec<Action>) {
    let files: Vec<String> = status.audio_files.iter().map(|p| file_name(p)).collect();
    widgets::detail(ui, "Audio", files.join(", "));
    widgets::detail(ui, "Written", format_size(status.bytes_written));
    if let Some(md) = &status.tracklist_file {
        ui.horizontal(|ui| {
            widgets::detail(ui, "Tracklist", file_name(md));
            if ui.small_button("Open").clicked() {
                actions.push(Action::Open(md.clone()));
            }
        });
    }
}

fn last_recording(ui: &mut Ui, last: &crate::recorder::RecordingResult, actions: &mut Vec<Action>) {
    widgets::caption(ui, "Last recording");
    let files: Vec<String> = last.audio_files.iter().map(|p| file_name(p)).collect();
    widgets::detail(
        ui,
        "Audio",
        if files.is_empty() {
            "none".to_string()
        } else {
            files.join(", ")
        },
    );
    widgets::detail(
        ui,
        "Length",
        format!(
            "{}, {} track{}",
            format_timestamp(last.length_secs),
            last.tracks,
            if last.tracks == 1 { "" } else { "s" }
        ),
    );
    if let Some(e) = &last.error {
        ui.label(RichText::new(e).color(pal::ERR));
    }
    ui.horizontal(|ui| {
        let target = last.audio_files.first().unwrap_or(&last.tracklist_file);
        if ui.button(reveal_label()).clicked() {
            actions.push(Action::Reveal(target.clone()));
        }
        if ui.button("Open Tracklist").clicked() {
            actions.push(Action::Open(last.tracklist_file.clone()));
        }
    });
}

fn track_table(ui: &mut Ui, status: &RecorderStatus, min_play_seconds: u64) {
    if status.tracks.is_empty() {
        widgets::hint(
            ui,
            format!("Tracks appear here once they have played for {min_play_seconds} s."),
        );
        return;
    }
    egui::Grid::new("recorder-tracks")
        .striped(true)
        .num_columns(5)
        .spacing(vec2(14.0, 4.0))
        .show(ui, |ui| {
            for heading in ["#", "Time", "Track", "Deck", "Source"] {
                widgets::caption(ui, heading);
            }
            ui.end_row();
            for (i, entry) in status.tracks.iter().enumerate() {
                ui.label(RichText::new((i + 1).to_string()).color(pal::TEXT_FAINT));
                ui.label(RichText::new(format_timestamp(entry.start)).font(theme::mono_font(12.0)));
                let artist = entry.artist();
                let track = if artist.is_empty() {
                    entry.title()
                } else {
                    format!("{artist} — {}", entry.title())
                };
                ui.label(RichText::new(track).color(pal::TEXT));
                ui.label(RichText::new(entry.deck()).color(theme::deck_color(entry.player)));
                ui.label(RichText::new(entry.source_label()).color(pal::TEXT_DIM));
                ui.end_row();
            }
        });
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

pub(super) fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Show in Finder"
    } else if cfg!(windows) {
        "Show in Explorer"
    } else {
        "Open Folder"
    }
}

/// Show a file in the system's file manager.
pub(super) fn reveal(path: &Path) -> std::io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg("-R").arg(path);
        c
    } else if cfg!(windows) {
        let mut c = Command::new("explorer");
        c.arg(format!("/select,{}", path.display()));
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(path.parent().unwrap_or(path));
        c
    };
    spawn(&mut command)
}

/// Open a file in its default app.
fn open(path: &Path) -> std::io::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(path);
        c
    } else if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]).arg(path);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    spawn(&mut command)
}

/// Start a helper program, collecting it when it exits so it leaves no zombie.
fn spawn(command: &mut Command) -> std::io::Result<()> {
    let mut child = command.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(peak: f32, clipped: u64) -> Levels {
        Levels {
            peaks: [peak, peak],
            channels: 2,
            clipped,
            silent_secs: 0.0,
            skipped_secs: 0.0,
        }
    }

    #[test]
    fn meters_rise_at_once_and_fall_steadily() {
        let start = Instant::now();
        let mut m = Meters::default();
        m.update(&levels(1.0, 0), start);
        assert_eq!(m.level_db[0], 0.0);
        m.update(&levels(0.0, 0), start + Duration::from_millis(500));
        assert!((m.level_db[0] + 12.0).abs() < 0.01, "{}", m.level_db[0]);
        // The peak is held, then follows the level.
        assert_eq!(m.peak_db[0], 0.0);
        m.update(&levels(0.0, 0), start + Duration::from_secs(3));
        assert_eq!(m.peak_db[0], METER_FLOOR_DB);
    }

    #[test]
    fn clip_light_follows_new_clips_only() {
        let start = Instant::now();
        let mut m = Meters::default();
        m.update(&levels(0.5, 0), start);
        assert!(!m.clipping(start));
        m.update(&levels(1.0, 3), start);
        assert!(m.clipping(start + Duration::from_secs(1)));
        assert!(!m.clipping(start + Duration::from_secs(4)));
        // A new input starts counting again from zero.
        m.update(&levels(0.5, 0), start + Duration::from_secs(5));
        m.update(&levels(1.0, 1), start + Duration::from_secs(6));
        assert!(m.clipping(start + Duration::from_secs(6)));
    }

    #[test]
    fn decibels_and_sizes() {
        assert_eq!(to_db(0.0), METER_FLOOR_DB);
        assert!((to_db(0.5) + 6.02).abs() < 0.01);
        assert_eq!(format_rate(44_100), "44.1 kHz");
        assert_eq!(format_rate(48_000), "48 kHz");
        let wav = RecorderConfig {
            format: AudioFormat::Wav,
            bit_depth: 24,
            ..Default::default()
        };
        assert_eq!(
            size_hint(&wav, 48_000),
            "An hour takes 1.0 GB. Files are split into parts before they reach 4 GB."
        );
        let mp3 = RecorderConfig {
            format: AudioFormat::Mp3,
            mp3_bitrate: 320,
            ..Default::default()
        };
        assert_eq!(size_hint(&mp3, 48_000), "An hour takes 144 MB.");
    }
}
