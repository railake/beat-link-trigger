//! The Monitor pages: MIDI and OSC messages as they are sent (decoded into note
//! names and message types), and the log, filterable by level and text, with a
//! count of problems not yet looked at shown in the sidebar.

use super::theme::{self, pal};
use super::widgets::{self, Segment};
use super::Gui;
use eframe::egui::{self, vec2, Color32, CornerRadius, RichText, Sense, Ui};
use std::time::{Duration, Instant};

/// Which log lines to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum LogLevel {
    #[default]
    All,
    Warnings,
    Errors,
}

/// State for the monitor pages.
pub struct MonitorState {
    log_filter: String,
    level: LogLevel,
    /// The newest problem (warning or error) the user has seen: (time, message).
    seen: Option<(String, String)>,
    unseen: usize,
    last_count: Instant,
    midi_filter: String,
}

impl Default for MonitorState {
    fn default() -> Self {
        MonitorState {
            log_filter: String::new(),
            level: LogLevel::All,
            seen: None,
            unseen: 0,
            last_count: Instant::now() - Duration::from_secs(10),
            midi_filter: String::new(),
        }
    }
}

fn is_problem(level: log::Level) -> bool {
    level <= log::Level::Warn
}

impl MonitorState {
    /// Warnings and errors logged since the Logs page was last looked at.
    pub fn unseen_problems(&self) -> usize {
        self.unseen
    }

    /// Note that every problem logged so far has been seen.
    pub fn mark_seen(&mut self) {
        let lines = crate::logs::buffer().lines();
        self.seen = lines
            .iter()
            .rev()
            .find(|l| is_problem(l.level))
            .map(|l| (l.time.clone(), l.message.clone()));
        self.unseen = 0;
    }

    /// Recount unseen problems (a few times a second at most).
    pub fn update_counts(&mut self) {
        if self.last_count.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.last_count = Instant::now();
        let lines = crate::logs::buffer().lines();
        self.unseen = lines
            .iter()
            .rev()
            .take_while(|l| {
                self.seen
                    .as_ref()
                    .map(|(t, m)| !(l.time == *t && l.message == *m))
                    .unwrap_or(true)
            })
            .filter(|l| is_problem(l.level))
            .count();
    }
}

const NOTE_NAMES: [&str; 12] = [
    "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
];

/// A MIDI note number as a name, with middle C (60) as C3 as in most DJ software.
fn note_name(n: u8) -> String {
    format!(
        "{}{}",
        NOTE_NAMES[usize::from(n % 12)],
        i16::from(n / 12) - 2
    )
}

/// Describe a MIDI message: (kind, details, color).
fn describe_midi(bytes: &[u8]) -> (&'static str, String, Color32) {
    let Some(&status) = bytes.first() else {
        return ("Empty", String::new(), pal::TEXT_FAINT.get());
    };
    let ch = (status & 0x0f) + 1;
    let d1 = bytes.get(1).copied().unwrap_or(0);
    let d2 = bytes.get(2).copied().unwrap_or(0);
    match status {
        0x80..=0x8f => (
            "Note Off",
            format!("{} ({d1}) · ch {ch}", note_name(d1)),
            pal::TEXT_DIM.get(),
        ),
        0x90..=0x9f if d2 == 0 => (
            "Note Off",
            format!("{} ({d1}) · ch {ch}", note_name(d1)),
            pal::TEXT_DIM.get(),
        ),
        0x90..=0x9f => (
            "Note On",
            format!("{} ({d1}) · vel {d2} · ch {ch}", note_name(d1)),
            pal::OK.get(),
        ),
        0xb0..=0xbf => ("CC", format!("{d1} = {d2} · ch {ch}"), pal::ACCENT.get()),
        0xc0..=0xcf => ("Program", format!("{d1} · ch {ch}"), pal::PHRASE_GROOVE),
        0xe0..=0xef => (
            "Pitch Bend",
            format!("{} · ch {ch}", (i32::from(d2) << 7 | i32::from(d1)) - 8192),
            pal::PHRASE_GROOVE,
        ),
        0xf8 => ("Clock", String::new(), pal::TEXT_FAINT.get()),
        0xfa => ("Start", String::new(), pal::PLAY),
        0xfb => ("Continue", String::new(), pal::PLAY),
        0xfc => ("Stop", String::new(), pal::ERR.get()),
        0xf0 => ("SysEx", format!("{} bytes", bytes.len()), pal::WARN.get()),
        _ => ("Other", String::new(), pal::TEXT_FAINT.get()),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl Gui {
    pub(super) fn midi_page(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                widgets::page_title(
                    ui,
                    "MIDI & OSC",
                    "Every message triggers, shows and expressions send, newest first.",
                )
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Clear").clicked() {
                    self.app.outputs.midi.clear_history();
                }
                if ui
                    .button("⟳ Rescan Outputs")
                    .on_hover_text("Look for MIDI devices again and reopen connections")
                    .clicked()
                {
                    self.app.outputs.midi.close_all();
                    self.refresh_midi_outputs();
                    let n = self.midi_outputs.len();
                    self.info(format!(
                        "Found {n} MIDI output{}.",
                        if n == 1 { "" } else { "s" }
                    ));
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.monitor.midi_filter)
                        .hint_text("🔍 Filter")
                        .desired_width(160.0),
                );
            });
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            widgets::caption(ui, "Outputs");
            if self.midi_outputs.is_empty() {
                widgets::hint(ui, "No MIDI outputs found. Connect a device or create a virtual port (IAC Driver on macOS).");
            }
            for name in &self.midi_outputs {
                widgets::pill(ui, name, pal::TEXT.get(), pal::BG_CONTROL.get());
            }
        });
        ui.add_space(10.0);

        let filter = self.monitor.midi_filter.trim().to_lowercase();
        let midi = self.app.outputs.midi.history();
        let osc = self.app.outputs.osc.history();
        let osc_height = if osc.is_empty() {
            0.0
        } else {
            (ui.available_height() * 0.3).clamp(90.0, 220.0)
        };

        // Filter first: a row skipped inside the table would still take up space.
        let midi_rows = newest_first(midi.len(), |j| {
            let (name, bytes) = &midi[j];
            midi_matches(name, bytes, &filter)
        });
        widgets::caption(ui, &format!("MIDI ({})", midi_rows.len()));
        message_table(
            ui,
            "midi-table",
            (ui.available_height() - osc_height - 24.0).max(120.0),
            midi_rows.len(),
            |ui, i| {
                let (name, bytes) = &midi[midi_rows[i]];
                let (kind, details, color) = describe_midi(bytes);
                let w = ui.available_width();
                ui.add_sized(
                    [w * 0.28, 18.0],
                    egui::Label::new(RichText::new(name).color(pal::TEXT_DIM)).truncate(),
                );
                ui.add_sized(
                    [86.0, 18.0],
                    egui::Label::new(RichText::new(kind).color(color)),
                );
                ui.add_sized(
                    [w * 0.32, 18.0],
                    egui::Label::new(RichText::new(details).color(pal::TEXT)).truncate(),
                );
                ui.label(
                    RichText::new(hex(bytes))
                        .font(theme::mono_font(11.5))
                        .color(pal::TEXT_FAINT),
                );
            },
        );
        if midi.is_empty() {
            widgets::hint(ui, "Nothing sent yet. Use a trigger's Test buttons, or play a deck, to see messages here.");
        }
        if !osc.is_empty() {
            ui.add_space(10.0);
            let osc_rows = newest_first(osc.len(), |j| {
                let (dest, address) = &osc[j];
                osc_matches(dest, address, &filter)
            });
            widgets::caption(ui, &format!("OSC ({})", osc_rows.len()));
            message_table(ui, "osc-table", osc_height, osc_rows.len(), |ui, i| {
                let (dest, address) = &osc[osc_rows[i]];
                ui.add_sized(
                    [ui.available_width() * 0.28, 18.0],
                    egui::Label::new(RichText::new(dest).color(pal::TEXT_DIM)),
                );
                ui.label(
                    RichText::new(address)
                        .font(theme::mono_font(12.0))
                        .color(pal::TEXT),
                );
            });
        }
    }

    pub(super) fn logs_page(&mut self, ui: &mut Ui) {
        self.monitor.mark_seen();
        let lines = crate::logs::buffer().lines();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                widgets::page_title(
                    ui,
                    "Logs",
                    "What Beat Link Trigger has been doing, and any problems.",
                )
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Clear").clicked() {
                    crate::logs::buffer().clear();
                }
                if ui
                    .button("Copy")
                    .on_hover_text("Copy the lines shown")
                    .clicked()
                {
                    let text = lines
                        .iter()
                        .filter(|l| self.monitor.wants(l))
                        .map(|l| format!("{} {:5} {}", l.time, l.level, l.message))
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.pending_copy = Some(text);
                    self.ok("Copied the log.");
                }
                if let Some(path) = crate::logs::log_file_path() {
                    if ui
                        .button("Copy File Path")
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        self.pending_copy = Some(path.display().to_string());
                    }
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.monitor.log_filter)
                        .hint_text("🔍 Filter")
                        .desired_width(180.0),
                );
                let warnings = lines.iter().filter(|l| l.level == log::Level::Warn).count();
                let errors = lines
                    .iter()
                    .filter(|l| l.level == log::Level::Error)
                    .count();
                let warn_label = format!("Warnings {warnings}");
                let err_label = format!("Errors {errors}");
                let segs = [
                    Segment::new(LogLevel::All, "All"),
                    Segment::new(LogLevel::Warnings, &warn_label).color(pal::WARN.get()),
                    Segment::new(LogLevel::Errors, &err_label).color(pal::ERR.get()),
                ];
                widgets::segmented(ui, "log-level", &mut self.monitor.level, &segs);
            });
        });
        ui.add_space(10.0);
        let shown: Vec<&crate::logs::LogLine> =
            lines.iter().filter(|l| self.monitor.wants(l)).collect();
        if shown.is_empty() {
            widgets::empty_state(
                ui,
                "📜",
                "No log lines",
                if lines.is_empty() {
                    "Nothing has been logged yet."
                } else {
                    "No lines match the filter."
                },
                |_| {},
            );
            return;
        }
        let row_height = 20.0;
        egui::Frame::new()
            .fill(pal::BG_WAVE)
            .corner_radius(CornerRadius::same(theme::R_MED))
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show_rows(ui, row_height, shown.len(), |ui, range| {
                        for line in &shown[range] {
                            ui.horizontal(|ui| {
                                ui.set_height(row_height);
                                let color = match line.level {
                                    log::Level::Error => pal::ERR,
                                    log::Level::Warn => pal::WARN,
                                    log::Level::Info => pal::TEXT_DIM,
                                    _ => pal::TEXT_FAINT,
                                };
                                ui.label(
                                    RichText::new(&line.time)
                                        .font(theme::mono_font(11.0))
                                        .color(pal::TEXT_FAINT),
                                );
                                let (r, _) =
                                    ui.allocate_exact_size(vec2(46.0, 15.0), Sense::hover());
                                ui.painter().rect_filled(
                                    r,
                                    CornerRadius::same(3),
                                    color.gamma_multiply(0.18),
                                );
                                ui.painter().text(
                                    r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    line.level.as_str(),
                                    theme::display_font(9.5),
                                    *color,
                                );
                                let text_color = if is_problem(line.level) {
                                    color
                                } else {
                                    pal::TEXT
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&line.message)
                                            .font(theme::mono_font(12.0))
                                            .color(text_color),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(format!("{}\n{}", line.target, line.message));
                            });
                        }
                    });
            });
    }
}

impl MonitorState {
    fn wants(&self, l: &crate::logs::LogLine) -> bool {
        let level_ok = match self.level {
            LogLevel::All => true,
            LogLevel::Warnings => l.level <= log::Level::Warn,
            LogLevel::Errors => l.level == log::Level::Error,
        };
        let filter = self.log_filter.trim().to_lowercase();
        level_ok
            && (filter.is_empty()
                || l.message.to_lowercase().contains(&filter)
                || l.target.to_lowercase().contains(&filter))
    }
}

/// The indexes of the messages in a history (oldest first) that pass `keep`,
/// newest first.
fn newest_first(len: usize, keep: impl Fn(usize) -> bool) -> Vec<usize> {
    (0..len).rev().filter(|&i| keep(i)).collect()
}

/// Whether a sent MIDI message matches the (lowercase) filter.
fn midi_matches(name: &str, bytes: &[u8], filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    let (kind, details, _) = describe_midi(bytes);
    format!("{name} {kind} {details}")
        .to_lowercase()
        .contains(filter)
}

/// Whether a sent OSC message matches the (lowercase) filter.
fn osc_matches(dest: &str, address: &str, filter: &str) -> bool {
    filter.is_empty() || format!("{dest} {address}").to_lowercase().contains(filter)
}

/// A table of messages. `row` draws row `i`; the caller filters beforehand, as
/// every row drawn here takes up space.
fn message_table(
    ui: &mut Ui,
    id: &str,
    height: f32,
    count: usize,
    mut row: impl FnMut(&mut Ui, usize),
) {
    egui::Frame::new()
        .fill(pal::BG_WAVE)
        .corner_radius(CornerRadius::same(theme::R_MED))
        .inner_margin(egui::Margin::same(6))
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt(id)
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for i in 0..count {
                        ui.horizontal(|ui| row(ui, i));
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_midi_messages() {
        assert_eq!(describe_midi(&[0x90, 60, 100]).0, "Note On");
        assert!(describe_midi(&[0x90, 60, 100]).1.starts_with("C3 (60)"));
        assert_eq!(describe_midi(&[0x91, 61, 0]).0, "Note Off");
        assert!(describe_midi(&[0xb2, 7, 64]).1.ends_with("ch 3"));
        assert_eq!(describe_midi(&[0xf8]).0, "Clock");
        assert_eq!(describe_midi(&[]).0, "Empty");
        assert_eq!(note_name(0), "C-2");
        assert_eq!(note_name(127), "G8");
        assert_eq!(hex(&[0x90, 0x3c]), "90 3C");
    }

    #[test]
    fn filtered_messages_are_left_out_before_the_table_and_newest_come_first() {
        let midi: Vec<(String, Vec<u8>)> = vec![
            ("IAC Bus 1".into(), vec![0x90, 60, 100]),
            ("IAC Bus 1".into(), vec![0xf8]),
            ("IAC Bus 2".into(), vec![0x91, 61, 0]),
        ];
        let rows = |filter: &str| {
            newest_first(midi.len(), |j| midi_matches(&midi[j].0, &midi[j].1, filter))
        };
        assert_eq!(rows(""), vec![2, 1, 0]);
        assert_eq!(rows("note"), vec![2, 0]);
        assert_eq!(rows("bus 2"), vec![2]);
        assert_eq!(rows("clock"), vec![1]);
        assert!(rows("nothing like this").is_empty());
        assert!(osc_matches("127.0.0.1:9000", "/deck/1/beat", "/deck/1"));
        assert!(osc_matches("127.0.0.1:9000", "/deck/1/beat", ""));
        assert!(!osc_matches("127.0.0.1:9000", "/deck/1/beat", "/mixer"));
    }
}
