//! The DVS window: choose the turntable's audio input and timecode, pick a control
//! mode, calibrate, and watch the signal. It is self-contained so it stays out of the
//! way of work on the rest of the interface.

use std::time::Duration;

use eframe::egui::{self, Color32, RichText, Sense, Stroke, Vec2};

use crate::app::App;
use crate::dvs::calibration::CalibrationStep;
use crate::dvs::format::FORMATS;
use crate::dvs::{Calibration, ControlMode, DvsConfig, DvsStatus};

/// Window state that isn't part of the saved settings.
#[derive(Default)]
pub struct DvsWindow {
    #[cfg(feature = "dvs")]
    devices: Option<Vec<crate::dvs::audio::InputDevice>>,
}

const GOOD: Color32 = Color32::from_rgb(90, 210, 120);
const WARN: Color32 = Color32::from_rgb(240, 170, 60);
const BAD: Color32 = Color32::LIGHT_RED;

fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0);
    format!("{}:{:04.1}", (s / 60.0) as u64, s % 60.0)
}

impl DvsWindow {
    /// Draw the window. `open` is cleared when the user closes it.
    pub fn show(&mut self, ctx: &egui::Context, app: &App, open: &mut bool) {
        let status = app.dvs.status();
        let mut config = app.dvs.config();
        let before = config.clone();
        egui::Window::new("DVS (Timecode Vinyl)").open(open).default_width(440.0).show(ctx, |ui| {
            ui.label("Control a player from a real turntable and timecode vinyl. Triggers, shows and Link follow it like a CDJ.");
            ui.separator();
            self.input_section(ui, app, &mut config, &status);
            ui.separator();
            mode_section(ui, app, &mut config, &status);
            ui.separator();
            signal_section(ui, &config, &status);
            ui.separator();
            calibration_section(ui, app, &status);
        });
        if config != before {
            // The window never edits the noise threshold; keep whatever calibration
            // may have saved since this frame read the settings.
            app.dvs.update_config(|c| {
                let threshold = c.noise_threshold;
                *c = config;
                c.noise_threshold = threshold;
            });
        }
        if status.running || status.starting || matches!(status.calibration, Some(Calibration::Listening(_))) {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    fn input_section(&mut self, ui: &mut egui::Ui, app: &App, config: &mut DvsConfig, status: &DvsStatus) {
        ui.label(RichText::new("Input").strong());
        egui::Grid::new("dvs-input").num_columns(2).show(ui, |ui| {
            ui.label("Audio input");
            ui.horizontal(|ui| {
                self.device_picker(ui, config);
            });
            ui.end_row();
            ui.label("Timecode");
            egui::ComboBox::from_id_salt("dvs-format")
                .selected_text(config.format().name)
                .show_ui(ui, |ui| {
                    for f in FORMATS.iter() {
                        ui.selectable_value(&mut config.format, f.id.to_string(), f.name);
                    }
                });
            ui.end_row();
            ui.label("");
            ui.checkbox(&mut config.swap_channels, "Swap left and right channels");
            ui.end_row();
        });
        ui.horizontal(|ui| {
            if status.starting {
                ui.spinner();
                ui.label("Opening the audio input…");
            } else if status.running {
                if ui.button("⏹ Stop DVS").clicked() {
                    app.dvs.stop();
                }
            } else if ui.button("▶ Start DVS").clicked() {
                // Apply any change made in this frame before opening the input.
                let chosen = config.clone();
                app.dvs.update_config(|c| {
                    let threshold = c.noise_threshold;
                    *c = chosen;
                    c.noise_threshold = threshold;
                });
                app.dvs.start_in_background();
            }
            ui.checkbox(&mut config.enabled, "Start when Beat Link Trigger opens");
        });
        if let Some(device) = &status.device {
            let rate = status.sample_rate.map(|r| format!(", {r:.0} Hz")).unwrap_or_default();
            let player = status.player.map(|n| format!(", driving simulated Player {n}")).unwrap_or_default();
            ui.label(RichText::new(format!("Listening to {device}{rate}{player}.")).small());
        }
        if let Some(e) = &status.error {
            ui.label(RichText::new(e).color(BAD));
        }
    }

    #[cfg(feature = "dvs")]
    fn device_picker(&mut self, ui: &mut egui::Ui, config: &mut DvsConfig) {
        let devices = self.devices.get_or_insert_with(crate::dvs::audio::input_devices);
        let selected = config.device.clone().unwrap_or_else(|| "System default".into());
        egui::ComboBox::from_id_salt("dvs-device").selected_text(selected).show_ui(ui, |ui| {
            ui.selectable_value(&mut config.device, None, "System default");
            for d in devices.iter() {
                ui.selectable_value(&mut config.device, Some(d.name.clone()), &d.name);
            }
        });
        let channels = config
            .device
            .as_ref()
            .and_then(|n| devices.iter().find(|d| &d.name == n))
            .map(|d| d.channels)
            .unwrap_or(2);
        let pairs = (channels / 2).max(1);
        let pair_label = |left: u16| format!("Channels {} & {}", left + 1, left + 2);
        egui::ComboBox::from_id_salt("dvs-channels")
            .selected_text(pair_label(config.left_channel))
            .show_ui(ui, |ui| {
                for p in 0..pairs {
                    ui.selectable_value(&mut config.left_channel, p * 2, pair_label(p * 2));
                }
            });
        if ui.button("⟳").on_hover_text("Look for audio inputs again").clicked() {
            self.devices = None;
        }
    }

    #[cfg(not(feature = "dvs"))]
    fn device_picker(&mut self, ui: &mut egui::Ui, _config: &mut DvsConfig) {
        ui.label(RichText::new("This build has no audio input support.").color(BAD));
    }
}

fn mode_section(ui: &mut egui::Ui, app: &App, config: &mut DvsConfig, status: &DvsStatus) {
    ui.label(RichText::new("Control").strong());
    let absolute_ok = config.format().supports_absolute();
    ui.horizontal(|ui| {
        for mode in ControlMode::ALL {
            let enabled = mode != ControlMode::Absolute || absolute_ok;
            let selected = status.mode == mode;
            if ui.add_enabled(enabled, egui::SelectableLabel::new(selected, mode.label())).clicked() && !selected {
                app.dvs.set_mode(mode);
                config.mode = mode;
            }
        }
        if status.mode != config.mode {
            ui.label(RichText::new("(switched by a cue jump)").small().weak());
        }
    });
    if !absolute_ok {
        ui.label(RichText::new("This control signal supports relative mode only.").small().color(WARN));
    } else if config.format == "serato-cv02" {
        ui.label(
            RichText::new("Absolute position decoding is experimental: it has not been checked against a real record yet.")
                .small()
                .weak(),
        );
    }
    ui.horizontal(|ui| {
        ui.label("Sensitivity");
        for s in crate::dvs::decoder::Sensitivity::ALL {
            ui.radio_value(&mut config.sensitivity, s, s.label());
        }
    });
    ui.checkbox(&mut config.needle_drop_in_relative, "Needle drop in Relative mode")
        .on_hover_text("Dropping the needle somewhere else on the record moves the player by the same amount.");
}

fn signal_section(ui: &mut egui::Ui, config: &DvsConfig, status: &DvsStatus) {
    ui.label(RichText::new("Signal").strong());
    ui.horizontal(|ui| {
        scope(ui, status);
        ui.vertical(|ui| {
            let r = &status.reading;
            let (text, color) = match (status.running, r.signal) {
                (false, _) => ("Not listening".to_string(), Color32::GRAY),
                (true, false) => ("No signal".to_string(), WARN),
                (true, true) if r.speed < -0.02 => (format!("◀ Reverse {:.1}%", (r.speed.abs() - 1.0) * 100.0), GOOD),
                (true, true) if r.speed.abs() <= 0.02 => ("Stopped".to_string(), GOOD),
                (true, true) => (format!("▶ {:+.2}%", (r.speed - 1.0) * 100.0), GOOD),
            };
            ui.label(RichText::new(text).color(color).size(18.0));
            ui.add(egui::ProgressBar::new((r.level * 2.0).clamp(0.0, 1.0)).desired_width(180.0).text("Level"));
            match r.position {
                Some(p) => {
                    let label = if r.locked { "Needle at" } else { "Needle at (estimated)" };
                    ui.label(format!("{label} {}", clock(p)));
                    if let Some(left) = status.remaining_on_record(config.format()) {
                        let color = if left < 60.0 { WARN } else { ui.visuals().text_color() };
                        ui.label(RichText::new(format!("Remaining on vinyl {}", clock(left))).color(color));
                    }
                }
                None if config.format().supports_absolute() && r.signal => {
                    ui.label(RichText::new("Finding position…").weak());
                }
                None => {}
            }
        });
    });
}

/// The X/Y scope djay Pro shows: a clean timecode signal draws a steady ring.
fn scope(ui: &mut egui::Ui, status: &DvsStatus) {
    let size = 140.0;
    let (response, painter) = ui.allocate_painter(Vec2::splat(size), Sense::hover());
    let rect = response.rect;
    painter.rect_filled(rect, 4.0, Color32::from_gray(18));
    let c = rect.center();
    painter.line_segment(
        [egui::pos2(rect.left(), c.y), egui::pos2(rect.right(), c.y)],
        Stroke::new(1.0_f32, Color32::from_gray(45)),
    );
    painter.line_segment(
        [egui::pos2(c.x, rect.top()), egui::pos2(c.x, rect.bottom())],
        Stroke::new(1.0_f32, Color32::from_gray(45)),
    );
    let peak = status.scope.iter().fold(0.05f32, |m, (l, r)| m.max(l.abs()).max(r.abs()));
    let scale = size * 0.45 / peak;
    let color = if status.reading.signal { GOOD } else { WARN };
    for (l, r) in &status.scope {
        painter.circle_filled(egui::pos2(c.x + l * scale, c.y - r * scale), 1.0, color.gamma_multiply(0.7));
    }
    response.on_hover_text("Left channel across, right channel up. A round, steady ring means a clean signal.");
}

fn calibration_section(ui: &mut egui::Ui, app: &App, status: &DvsStatus) {
    ui.label(RichText::new("Calibration").strong());
    ui.label(
        RichText::new(
            "Calibrate whenever you change the turntable, mixer, audio interface, stylus, cartridge, tonearm weight, control record or setup location.",
        )
        .small(),
    );
    let listening = matches!(status.calibration, Some(Calibration::Listening(_)));
    ui.add_enabled_ui(status.running && !listening, |ui| {
        ui.horizontal(|ui| {
            if ui.button("1. Record stopped").on_hover_text(CalibrationStep::Stopped.instruction()).clicked() {
                app.dvs.calibrate(CalibrationStep::Stopped);
            }
            if ui
                .button("2. Record playing at ±0%")
                .on_hover_text(CalibrationStep::Playing.instruction())
                .clicked()
            {
                app.dvs.calibrate(CalibrationStep::Playing);
            }
        });
    });
    match &status.calibration {
        Some(Calibration::Listening(step)) => {
            ui.label(step.instruction());
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Calibrating…");
            });
        }
        Some(Calibration::Finished(step, report)) => {
            if report.issues.is_empty() {
                let detail = match (step, report.noise_threshold, report.measured_speed) {
                    (_, Some(t), _) => format!("Noise threshold set to {t:.3}."),
                    (_, _, Some(s)) => format!("Signal is good; measured speed {:+.2}%.", (s - 1.0) * 100.0),
                    _ => String::new(),
                };
                ui.label(RichText::new(format!("✔ Done. {detail}")).color(GOOD));
            }
            for issue in &report.issues {
                let color = if issue.is_critical() { BAD } else { WARN };
                ui.label(RichText::new(format!("• {}", issue.advice())).color(color));
            }
        }
        None if !status.running => {
            ui.label(RichText::new("Start DVS to calibrate.").weak());
        }
        None => {}
    }
}
