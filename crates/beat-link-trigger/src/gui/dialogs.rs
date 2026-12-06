//! Transient and modal UI: toast notifications, confirmation sheets for
//! destructive actions, native open/save panels (with a typed-path fallback where
//! no panel can be shown), and the About and keyboard shortcut sheets.

use super::theme::{pal, R_LARGE};
use super::{widgets, Gui};
use eframe::egui::{
    self, vec2, Align2, Color32, CornerRadius, Frame, Id, Margin, RichText, Stroke,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The color and icon of a toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Info,
    Error,
}

struct Toast {
    tone: Tone,
    text: String,
    born: Instant,
}

impl Toast {
    fn lifetime(&self) -> Duration {
        Duration::from_millis(if self.tone == Tone::Error { 9000 } else { 4500 })
    }
}

/// File actions that may need a typed path when no native panel is available.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathAction {
    OpenTriggers,
    SaveTriggers,
    OpenShow,
    NewShow,
    Report,
}

impl PathAction {
    fn title(self) -> &'static str {
        match self {
            PathAction::OpenTriggers => "Open Triggers",
            PathAction::SaveTriggers => "Save Triggers",
            PathAction::OpenShow => "Open Show",
            PathAction::NewShow => "New Show",
            PathAction::Report => "Write Expression Report",
        }
    }

    pub fn failure(self) -> &'static str {
        match self {
            PathAction::OpenTriggers => "Unable to open triggers",
            PathAction::SaveTriggers => "Unable to save triggers",
            PathAction::OpenShow => "Unable to open show",
            PathAction::NewShow => "Unable to create show",
            PathAction::Report => "Unable to write the report",
        }
    }
}

/// What a confirmation sheet does when accepted.
#[derive(Debug, Clone, PartialEq)]
pub enum ConfirmAction {
    ClearTriggers,
    DeleteTrigger(String),
    CloseShow(usize),
    RemoveShowTrack {
        show: usize,
        signature: String,
    },
    RemoveCue {
        show: usize,
        signature: String,
        uuid: String,
    },
    DiscardEditor(usize),
    /// Quit even though shows or expressions have unsaved edits.
    Quit,
}

pub struct Confirm {
    pub title: String,
    pub body: String,
    pub action_label: String,
    pub action: ConfirmAction,
}

struct PathPrompt {
    action: PathAction,
    path: String,
}

#[derive(Default)]
pub struct Dialogs {
    toasts: Vec<Toast>,
    confirm: Option<Confirm>,
    prompt: Option<PathPrompt>,
    pub show_about: bool,
    pub show_shortcuts: bool,
}

/// A quick return from a native panel means none could be shown (no portal on
/// Linux, for example) rather than that the user cancelled.
const NO_PANEL: Duration = Duration::from_millis(150);

impl Dialogs {
    pub fn toast(&mut self, tone: Tone, text: impl Into<String>) {
        let text = text.into();
        match tone {
            Tone::Error => log::warn!("{text}"),
            _ => log::info!("{text}"),
        }
        self.toasts.push(Toast {
            tone,
            text,
            born: Instant::now(),
        });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
    }

    pub fn confirm(&mut self, confirm: Confirm) {
        self.confirm = Some(confirm);
    }

    pub fn open_file(
        &mut self,
        title: &str,
        filter: &str,
        extensions: &[&str],
        action: PathAction,
    ) -> Option<PathBuf> {
        let started = Instant::now();
        let picked = rfd::FileDialog::new()
            .set_title(title)
            .add_filter(filter, extensions)
            .add_filter("All files", &["*"])
            .pick_file();
        self.fallback_if_unavailable(picked, started, action)
    }

    pub fn save_file(
        &mut self,
        title: &str,
        filter: &str,
        extensions: &[&str],
        default_name: &str,
        action: PathAction,
    ) -> Option<PathBuf> {
        let started = Instant::now();
        let picked = rfd::FileDialog::new()
            .set_title(title)
            .add_filter(filter, extensions)
            .set_file_name(default_name)
            .save_file();
        self.fallback_if_unavailable(picked, started, action)
    }

    fn fallback_if_unavailable(
        &mut self,
        picked: Option<PathBuf>,
        started: Instant,
        action: PathAction,
    ) -> Option<PathBuf> {
        if picked.is_none() && started.elapsed() < NO_PANEL {
            self.prompt = Some(PathPrompt {
                action,
                path: String::new(),
            });
        }
        picked
    }
}

/// Choose a file for a settings field (the field itself can always be typed in).
pub fn choose_file(title: &str, filter: &str, extensions: &[&str]) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title(title)
        .add_filter(filter, extensions)
        .add_filter("All files", &["*"])
        .pick_file()
}

/// Choose where to write a file for a settings field.
pub fn choose_save_file(
    title: &str,
    filter: &str,
    extensions: &[&str],
    default_name: &str,
) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title(title)
        .add_filter(filter, extensions)
        .set_file_name(default_name)
        .save_file()
}

/// Choose a folder for a settings field.
pub fn choose_folder(title: &str) -> Option<PathBuf> {
    rfd::FileDialog::new().set_title(title).pick_folder()
}

/// A path for display: the file name, plus its folder when short.
pub fn short_path(p: &Path) -> String {
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string());
    match p.parent().and_then(|d| d.file_name()) {
        Some(dir) => format!("{}/{name}", dir.to_string_lossy()),
        None => name,
    }
}

/// What the quit confirmation says would be lost: the shows with unsaved edits
/// and whether editor tabs hold unapplied expressions. None when nothing would.
fn unsaved_summary(shows: &[String], unapplied_expressions: bool) -> Option<String> {
    let mut parts = Vec::new();
    match shows {
        [] => {}
        [one] => parts.push(format!("The show {one} has unsaved changes.")),
        many => parts.push(format!(
            "The shows {} have unsaved changes.",
            many.join(", ")
        )),
    }
    if unapplied_expressions {
        parts.push("Some expressions being edited have not been applied.".to_string());
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// A text field for a path with a Choose… button beside it. Returns true when the
/// path was changed.
pub fn path_field(
    ui: &mut egui::Ui,
    path: &mut String,
    hint: &str,
    width: f32,
    choose: impl FnOnce() -> Option<PathBuf>,
) -> bool {
    let (field, chosen) = path_row(ui, path, hint, width, choose);
    field.changed() || chosen
}

/// Like [`path_field`], but returns true only once the path is finished: when
/// the field loses focus (Return, Tab or a click elsewhere) or a path is chosen.
/// For settings that act on the path at once, such as opening a file, which
/// would otherwise act on every partial path typed on the way.
pub fn path_field_committed(
    ui: &mut egui::Ui,
    path: &mut String,
    hint: &str,
    width: f32,
    choose: impl FnOnce() -> Option<PathBuf>,
) -> bool {
    let (field, chosen) = path_row(ui, path, hint, width, choose);
    field.lost_focus() || chosen
}

/// The text field and Choose… button of a path field: the field's response,
/// and whether a path was chosen with the button.
fn path_row(
    ui: &mut egui::Ui,
    path: &mut String,
    hint: &str,
    width: f32,
    choose: impl FnOnce() -> Option<PathBuf>,
) -> (egui::Response, bool) {
    ui.horizontal(|ui| {
        let field = ui.add(
            egui::TextEdit::singleline(path)
                .hint_text(hint)
                .desired_width(width),
        );
        let mut chosen = false;
        if ui.button("Choose…").clicked() {
            if let Some(p) = choose() {
                *path = p.display().to_string();
                chosen = true;
            }
        }
        (field, chosen)
    })
    .inner
}

fn sheet_frame() -> Frame {
    Frame::new()
        .fill(pal::BG_CARD.get())
        .corner_radius(CornerRadius::same(R_LARGE))
        .inner_margin(Margin::same(20))
        .stroke(Stroke::new(1.0_f32, pal::SEPARATOR))
}

impl Gui {
    pub(super) fn dialogs_ui(&mut self, ctx: &egui::Context) {
        self.toasts_ui(ctx);
        self.confirm_ui(ctx);
        self.prompt_ui(ctx);
        if self.dialogs.show_about {
            self.about_ui(ctx);
        }
        if self.dialogs.show_shortcuts {
            self.shortcuts_ui(ctx);
        }
    }

    fn toasts_ui(&mut self, ctx: &egui::Context) {
        self.dialogs
            .toasts
            .retain(|t| t.born.elapsed() < t.lifetime());
        if self.dialogs.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let mut dismiss = None;
        egui::Area::new(Id::new("toasts"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -40.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width(380.0);
                for (i, t) in self.dialogs.toasts.iter().enumerate() {
                    let (icon, color) = match t.tone {
                        Tone::Ok => ("✔", pal::OK),
                        Tone::Info => ("ℹ", pal::ACCENT),
                        Tone::Error => ("⚠", pal::ERR),
                    };
                    let remaining = t.lifetime().saturating_sub(t.born.elapsed()).as_secs_f32();
                    let alpha = remaining.min(0.6) / 0.6;
                    let frame = Frame::new()
                        .fill(pal::BG_CONTROL.gamma_multiply(alpha))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(12, 9))
                        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.5 * alpha)))
                        .shadow(egui::Shadow {
                            offset: [0, 4],
                            blur: 14,
                            spread: 0,
                            color: Color32::from_black_alpha((90.0 * alpha) as u8),
                        });
                    let r = frame
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(icon).color(color.gamma_multiply(alpha)));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&t.text)
                                            .color(pal::TEXT.gamma_multiply(alpha)),
                                    )
                                    .wrap(),
                                );
                            });
                        })
                        .response;
                    if r.interact(egui::Sense::click()).clicked() {
                        dismiss = Some(i);
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some(i) = dismiss {
            self.dialogs.toasts.remove(i);
        }
    }

    fn confirm_ui(&mut self, ctx: &egui::Context) {
        let Some(c) = &self.dialogs.confirm else {
            return;
        };
        let mut decision = None;
        let modal = egui::Modal::new(Id::new("confirm"))
            .frame(sheet_frame())
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new(&c.title).size(17.0).color(pal::TEXT));
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(&c.body).color(pal::TEXT_DIM)).wrap());
                ui.add_space(16.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let destructive =
                        egui::Button::new(RichText::new(&c.action_label).color(Color32::WHITE))
                            .fill(pal::ERR)
                            .min_size(vec2(0.0, 26.0));
                    if ui.add(destructive).clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Enter))
                    {
                        decision = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        decision = Some(false);
                    }
                });
            });
        if modal.should_close() && decision.is_none() {
            decision = Some(false);
        }
        if let Some(accept) = decision {
            let c = self.dialogs.confirm.take().expect("confirm present");
            if accept {
                self.perform_confirmed(ctx, c.action);
            }
        }
    }

    fn perform_confirmed(&mut self, ctx: &egui::Context, action: ConfirmAction) {
        match action {
            ConfirmAction::ClearTriggers => {
                let mut s = self.app.current_settings();
                s.triggers = Vec::new();
                self.app.apply_settings(s);
                self.triggers.selected = None;
                self.refresh_clean_tabs();
                self.ok("Cleared the triggers.");
            }
            ConfirmAction::DeleteTrigger(uuid) => self.delete_trigger(&uuid),
            ConfirmAction::CloseShow(i) => self.close_show_at(i),
            ConfirmAction::RemoveShowTrack { show, signature } => {
                self.remove_show_track(show, &signature)
            }
            ConfirmAction::RemoveCue {
                show,
                signature,
                uuid,
            } => self.remove_cue(show, &signature, &uuid),
            ConfirmAction::DiscardEditor(i) => self.editor.close_tab(i),
            ConfirmAction::Quit => {
                // The close this sends comes back as a close request next frame,
                // which guard_quit then lets through.
                self.quit_confirmed = true;
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
            }
        }
    }

    /// Hold up closing the main window (the close button, File › Quit, ⌘Q) while
    /// shows or expression editor tabs have unsaved edits, and ask first.
    pub(super) fn guard_quit(&mut self, ctx: &egui::Context) {
        if self.quit_confirmed || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        let shows = self.app.shows.read().clone();
        let unsaved: Vec<String> = shows
            .iter()
            .filter(|r| self.shows.is_dirty(r))
            .map(|r| format!("“{}”", r.title()))
            .collect();
        let Some(body) = unsaved_summary(&unsaved, self.editor.has_unapplied()) else {
            return;
        };
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::CancelClose);
        self.dialogs.confirm(Confirm {
            title: "Quit without saving?".into(),
            body,
            action_label: "Quit Without Saving".into(),
            action: ConfirmAction::Quit,
        });
    }

    fn prompt_ui(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &mut self.dialogs.prompt else {
            return;
        };
        let mut go = false;
        let mut cancel = false;
        let modal = egui::Modal::new(Id::new("path-prompt"))
            .frame(sheet_frame())
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(
                    RichText::new(prompt.action.title())
                        .size(17.0)
                        .color(pal::TEXT),
                );
                widgets::hint(
                    ui,
                    "No file panel is available here, so type the full path.",
                );
                ui.add_space(8.0);
                let r = ui.add(
                    egui::TextEdit::singleline(&mut prompt.path)
                        .hint_text("/path/to/file")
                        .desired_width(f32::INFINITY),
                );
                r.request_focus();
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = true;
                }
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::primary_button(ui, "OK").clicked() {
                        go = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if modal.should_close() {
            cancel = true;
        }
        if go && !prompt.path.trim().is_empty() {
            let action = prompt.action;
            let path = PathBuf::from(prompt.path.trim());
            self.dialogs.prompt = None;
            self.perform_path_action(action, path);
        } else if cancel {
            self.dialogs.prompt = None;
        }
    }

    fn about_ui(&mut self, ctx: &egui::Context) {
        let modal = egui::Modal::new(Id::new("about")).frame(sheet_frame()).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                super::paint_logo(ui.painter(), rect);
                ui.label(RichText::new("Beat Link Trigger").size(20.0).color(pal::TEXT));
            });
            widgets::hint(ui, format!("Version {} (Rust rewrite)", crate::VERSION));
            ui.add_space(8.0);
            ui.label("Trigger events and automate shows in response to CDJ activity.");
            ui.add_space(6.0);
            widgets::hint(ui, "Originally by James Elliott / Deep Symmetry. Licensed under the Eclipse Public License 2.0.");
            widgets::hint(ui, "Not affiliated with AlphaTheta Corporation (Pioneer DJ).");
            if let Some(log) = crate::logs::log_file_path() {
                widgets::hint(ui, format!("Log file: {}", log.display()));
            }
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.button("Close").clicked()).inner
        });
        if modal.inner || modal.should_close() {
            self.dialogs.show_about = false;
        }
    }

    fn shortcuts_ui(&mut self, ctx: &egui::Context) {
        let rows = [
            (super::NEW_TRIGGER, "New trigger"),
            (super::OPEN, "Open triggers"),
            (super::SAVE, "Save"),
            (super::SAVE_AS, "Save as"),
            (super::TOGGLE_ONLINE, "Connect / disconnect (or reconnect)"),
            (
                super::CYCLE_VIEW,
                "Cycle deck view (waveforms, decks, library)",
            ),
            (super::preferences::OPEN_SETTINGS, "Settings"),
        ];
        let modal = egui::Modal::new(Id::new("shortcuts"))
            .frame(sheet_frame())
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(
                    RichText::new("Keyboard Shortcuts")
                        .size(17.0)
                        .color(pal::TEXT),
                );
                ui.add_space(8.0);
                egui::Grid::new("shortcut-grid")
                    .num_columns(2)
                    .spacing(vec2(24.0, 8.0))
                    .show(ui, |ui| {
                        for (shortcut, what) in rows {
                            ui.label(
                                RichText::new(ui.ctx().format_shortcut(&shortcut))
                                    .monospace()
                                    .color(pal::TEXT),
                            );
                            ui.label(RichText::new(what).color(pal::TEXT_DIM));
                            ui.end_row();
                        }
                        for (keys, what) in [("⌘↩", "Apply the expression being edited")] {
                            ui.label(RichText::new(keys).monospace().color(pal::TEXT));
                            ui.label(RichText::new(what).color(pal::TEXT_DIM));
                            ui.end_row();
                        }
                    });
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.button("Close").clicked()
                })
                .inner
            });
        if modal.inner || modal.should_close() {
            self.dialogs.show_shortcuts = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::unsaved_summary;

    #[test]
    fn nothing_unsaved_lets_quit_through() {
        assert_eq!(unsaved_summary(&[], false), None);
    }

    #[test]
    fn names_unsaved_shows_and_unapplied_expressions() {
        assert_eq!(
            unsaved_summary(&["“Gig”".into()], false).as_deref(),
            Some("The show “Gig” has unsaved changes.")
        );
        assert_eq!(
            unsaved_summary(&["“A”".into(), "“B”".into()], true).as_deref(),
            Some(
                "The shows “A”, “B” have unsaved changes. \
                 Some expressions being edited have not been applied."
            )
        );
        assert_eq!(
            unsaved_summary(&[], true).as_deref(),
            Some("Some expressions being edited have not been applied.")
        );
    }
}
