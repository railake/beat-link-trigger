//! The expression editor: one window with a tab per expression being edited,
//! Rhai syntax highlighting, a live compile check, Apply (⌘↩) / Revert, the
//! original Clojure from the Java version when there is one, and a searchable
//! reference of the values and functions expressions can use.

use super::theme::{self, pal};
use super::{dialogs, widgets, Gui};
use crate::expressions::{GLOBAL_EXPRESSIONS, TRIGGER_EXPRESSIONS};
use crate::shows::{CUE_EXPRESSIONS, TRACK_EXPRESSIONS};
use eframe::egui::{
    self, vec2, Color32, CornerRadius, Frame, Id, Key, KeyboardShortcut, Margin, Modifiers,
    RichText, Sense, Stroke, Ui,
};

/// Apply the expression in the front tab.
pub const APPLY: KeyboardShortcut = KeyboardShortcut::new(Modifiers::COMMAND, Key::Enter);

/// Which expression a tab is editing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExprTarget {
    Global(String),
    Trigger {
        uuid: String,
        kind: String,
    },
    Track {
        show: usize,
        signature: String,
        kind: String,
    },
    Cue {
        show: usize,
        signature: String,
        uuid: String,
        kind: String,
    },
}

/// One open expression.
struct Tab {
    target: ExprTarget,
    /// The expression's name ("Activation").
    title: String,
    /// What it belongs to ("Trigger 3 · Kick drum").
    owner: String,
    help: String,
    text: String,
    /// The text as last loaded or applied, to tell whether there are changes.
    saved: String,
    legacy: Option<String>,
    /// The compile result for `checked`.
    check: Result<(), String>,
    checked: Option<String>,
    /// Feedback from the last Apply.
    message: Option<(bool, String)>,
}

impl Tab {
    fn dirty(&self) -> bool {
        self.text != self.saved
    }
}

/// The open editors.
#[derive(Default)]
pub struct Editors {
    tabs: Vec<Tab>,
    active: usize,
    open: bool,
    /// Whether the language reference window is showing.
    pub show_reference: bool,
    reference_filter: String,
    /// Text the reference asked to insert at the cursor.
    insert: Option<String>,
}

impl Editors {
    /// Close a tab, discarding any changes.
    pub fn close_tab(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.tabs.remove(i);
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        if self.tabs.is_empty() {
            self.open = false;
        }
    }

    /// Whether any tab, showing or hidden, has edits that were never applied.
    pub fn has_unapplied(&self) -> bool {
        self.tabs.iter().any(Tab::dirty)
    }

    /// Show `closed` was closed, so later shows moved down one place. Tabs on
    /// the closed show point at no show (Apply then reports it closed rather
    /// than writing into whichever show took its place).
    pub fn show_closed(&mut self, closed: usize) {
        for tab in &mut self.tabs {
            if let ExprTarget::Track { show, .. } | ExprTarget::Cue { show, .. } = &mut tab.target {
                if *show == closed {
                    *show = usize::MAX;
                } else if *show > closed && *show != usize::MAX {
                    *show -= 1;
                }
            }
        }
    }
}

impl Gui {
    /// Open (or bring forward) an editor for an expression.
    pub(super) fn open_editor(&mut self, target: ExprTarget) {
        self.editor.open = true;
        if let Some(i) = self.editor.tabs.iter().position(|t| t.target == target) {
            self.editor.active = i;
            return;
        }
        let Some((title, owner, help, text, legacy)) = self.load_expression(&target) else {
            self.err("That expression no longer exists.");
            return;
        };
        self.editor.tabs.push(Tab {
            target,
            title,
            owner,
            help,
            saved: text.clone(),
            text,
            legacy,
            check: Ok(()),
            checked: None,
            message: None,
        });
        self.editor.active = self.editor.tabs.len() - 1;
    }

    /// Reload every tab without unapplied edits from its expression's current
    /// source, after the triggers were replaced or cleared underneath it, so a
    /// later Apply cannot write the old text back. Tabs whose expression is
    /// gone keep their text; Apply then reports it missing.
    pub(super) fn refresh_clean_tabs(&mut self) {
        for i in 0..self.editor.tabs.len() {
            if self.editor.tabs[i].dirty() {
                continue;
            }
            let Some((title, owner, help, text, legacy)) =
                self.load_expression(&self.editor.tabs[i].target)
            else {
                continue;
            };
            let tab = &mut self.editor.tabs[i];
            tab.title = title;
            tab.owner = owner;
            tab.help = help;
            tab.saved = text.clone();
            tab.text = text;
            tab.legacy = legacy;
            tab.checked = None;
            tab.message = None;
        }
    }

    /// Read an expression's current source and describe it.
    fn load_expression(
        &self,
        target: &ExprTarget,
    ) -> Option<(String, String, String, String, Option<String>)> {
        let short = |t: &str| t.trim_end_matches(" Expression").to_string();
        match target {
            ExprTarget::Global(kind) => {
                let s = self.app.settings.read();
                let (_, title, help) = GLOBAL_EXPRESSIONS
                    .iter()
                    .find(|(k, _, _)| k == kind)
                    .copied()?;
                Some((
                    short(title),
                    "Global".into(),
                    help.to_string(),
                    s.global_expression(kind).to_string(),
                    s.legacy_expressions.get(kind).cloned(),
                ))
            }
            ExprTarget::Trigger { uuid, kind } => {
                let views = self.app.triggers.views();
                let v = views.iter().find(|v| &v.config.uuid == uuid)?;
                let (_, title, help) = TRIGGER_EXPRESSIONS
                    .iter()
                    .find(|(k, _, _)| k == kind)
                    .copied()?;
                let owner = if v.config.comment.trim().is_empty() {
                    format!("Trigger {}", v.index + 1)
                } else {
                    format!("Trigger {} · {}", v.index + 1, v.config.comment.trim())
                };
                Some((
                    short(title),
                    owner,
                    help.to_string(),
                    v.config.expression(kind).to_string(),
                    v.config.legacy_expressions.get(kind).cloned(),
                ))
            }
            ExprTarget::Track {
                show,
                signature,
                kind,
            } => {
                let runner = self.app.shows.read().get(*show).cloned()?;
                let s = runner.show.read();
                let t = s.tracks.get(signature)?;
                let title = TRACK_EXPRESSIONS
                    .iter()
                    .find(|(k, _)| k == kind)
                    .map(|(_, t)| *t)?;
                Some((
                    short(title),
                    format!("{} · {}", runner.title(), t.metadata.title),
                    String::new(),
                    t.expressions.get(kind).cloned().unwrap_or_default(),
                    t.legacy_expressions.get(kind).cloned(),
                ))
            }
            ExprTarget::Cue {
                show,
                signature,
                uuid,
                kind,
            } => {
                let runner = self.app.shows.read().get(*show).cloned()?;
                let s = runner.show.read();
                let t = s.tracks.get(signature)?;
                let c = t.cues.iter().find(|c| &c.uuid == uuid)?;
                let title = CUE_EXPRESSIONS
                    .iter()
                    .find(|(k, _)| k == kind)
                    .map(|(_, t)| *t)?;
                let cue = if c.comment.trim().is_empty() {
                    format!("beats {}–{}", c.start, c.end)
                } else {
                    c.comment.trim().to_string()
                };
                Some((
                    short(title),
                    format!("{} · cue {cue}", t.metadata.title),
                    String::new(),
                    c.expressions.get(kind).cloned().unwrap_or_default(),
                    c.legacy_expressions.get(kind).cloned(),
                ))
            }
        }
    }

    /// Store a tab's text in the trigger, global setting, show track or cue.
    fn apply_editor(&mut self, index: usize) {
        let Some(tab) = self.editor.tabs.get(index) else {
            return;
        };
        let (target, text) = (tab.target.clone(), tab.text.clone());
        let set = |map: &mut std::collections::BTreeMap<String, String>, kind: &str| {
            if text.trim().is_empty() {
                map.remove(kind);
            } else {
                map.insert(kind.to_string(), text.clone());
            }
        };
        let result: Result<(), String> = match &target {
            ExprTarget::Global(kind) => {
                // Recompile only, rather than reloading every trigger: held outputs
                // and expression state carry on (a setup edit re-runs shutdown, setup).
                let old = self.app.current_settings();
                let mut s = old.clone();
                set(&mut s.expressions, kind);
                *self.app.settings.write() = s.clone();
                self.app.triggers.update_globals(&old, &s);
                if old.global_expression("shared") != s.global_expression("shared") {
                    for show in self.app.shows.read().iter() {
                        show.compile_all();
                    }
                }
                Ok(())
            }
            ExprTarget::Trigger { uuid, kind } => match self
                .app
                .triggers
                .views()
                .into_iter()
                .find(|v| &v.config.uuid == uuid)
            {
                Some(v) => {
                    let mut c = v.config;
                    set(&mut c.expressions, kind);
                    self.app.triggers.update(v.index, c);
                    Ok(())
                }
                None => Err("That trigger no longer exists.".into()),
            },
            ExprTarget::Track {
                show,
                signature,
                kind,
            } => match self.app.shows.read().get(*show).cloned() {
                Some(r) => {
                    let found = match r.show.write().tracks.get_mut(signature) {
                        Some(t) => {
                            set(&mut t.expressions, kind);
                            true
                        }
                        None => false,
                    };
                    if found {
                        r.compile_all();
                        Ok(())
                    } else {
                        Err("That track is no longer in the show.".into())
                    }
                }
                None => Err("That show is no longer open.".into()),
            },
            ExprTarget::Cue {
                show,
                signature,
                uuid,
                kind,
            } => match self.app.shows.read().get(*show).cloned() {
                Some(r) => {
                    let found = match r
                        .show
                        .write()
                        .tracks
                        .get_mut(signature)
                        .and_then(|t| t.cues.iter_mut().find(|c| &c.uuid == uuid))
                    {
                        Some(c) => {
                            set(&mut c.expressions, kind);
                            true
                        }
                        None => false,
                    };
                    if found {
                        r.compile_all();
                        Ok(())
                    } else {
                        Err("That cue no longer exists.".into())
                    }
                }
                None => Err("That show is no longer open.".into()),
            },
        };
        let compiles = self
            .app
            .expressions
            .compile(&text, "expression")
            .map(|_| ())
            .map_err(|e| e.message);
        let tab = &mut self.editor.tabs[index];
        tab.message = Some(match (result, compiles) {
            (Err(msg), _) => (false, msg),
            (Ok(()), Err(err)) => {
                tab.saved = text;
                (
                    false,
                    format!("Applied, but it does not compile yet: {err}"),
                )
            }
            (Ok(()), Ok(())) => {
                tab.saved = text;
                (true, "Applied.".into())
            }
        });
    }

    /// Ask before closing a tab with unapplied changes.
    fn request_close_tab(&mut self, i: usize) {
        let Some(tab) = self.editor.tabs.get(i) else {
            return;
        };
        if tab.dirty() {
            self.dialogs.confirm(dialogs::Confirm {
                title: format!("Discard changes to {}?", tab.title),
                body: format!("{} has edits that have not been applied.", tab.owner),
                action_label: "Discard Changes".into(),
                action: dialogs::ConfirmAction::DiscardEditor(i),
            });
        } else {
            self.editor.close_tab(i);
        }
    }

    pub(super) fn editor_window(&mut self, ctx: &egui::Context) {
        if self.editor.show_reference {
            self.reference_window(ctx);
        }
        if !self.editor.open || self.editor.tabs.is_empty() {
            return;
        }
        self.editor.active = self.editor.active.min(self.editor.tabs.len() - 1);
        let mut open = true;
        let mut close = None;
        let mut apply = false;
        let frame = Frame::new()
            .fill(pal::BG_CARD.get())
            .corner_radius(CornerRadius::same(theme::R_LARGE))
            .stroke(Stroke::new(1.0_f32, pal::SEPARATOR_STRONG))
            .inner_margin(Margin::same(0));
        egui::Window::new("Expression Editor")
            .id(Id::new("expression-editor"))
            .open(&mut open)
            .frame(frame)
            .title_bar(false)
            .default_size([820.0, 560.0])
            .min_size([520.0, 320.0])
            .resizable(true)
            .collapsible(false)
            .show(ctx, |ui| {
                let (c, a) = self.editor_tabs(ui);
                close = c;
                apply |= a;
                let i = self.editor.active;
                let insert = self.editor.insert.take();
                let tab = &mut self.editor.tabs[i];
                if tab.checked.as_deref() != Some(tab.text.as_str()) {
                    tab.check = self
                        .app
                        .expressions
                        .compile(&tab.text, "expression")
                        .map(|_| ())
                        .map_err(|e| e.message);
                    tab.checked = Some(tab.text.clone());
                }
                let (apply_clicked, revert, reference) = editor_body(ui, tab, insert);
                apply |= apply_clicked;
                if revert {
                    tab.text = tab.saved.clone();
                    tab.message = None;
                }
                if reference {
                    self.editor.show_reference = !self.editor.show_reference;
                }
            });
        if ctx.input_mut(|i| i.consume_shortcut(&APPLY)) {
            apply = true;
        }
        if apply {
            self.apply_editor(self.editor.active);
        }
        if let Some(i) = close {
            self.request_close_tab(i);
        }
        if !open {
            self.editor.open = false;
        }
    }

    /// The tab strip, with the window's close button at the right. Returns a tab
    /// to close and whether Apply was requested.
    fn editor_tabs(&mut self, ui: &mut Ui) -> (Option<usize>, bool) {
        let mut close = None;
        let mut hide = false;
        Frame::new()
            .fill(pal::BG_POPOVER.get())
            .inner_margin(Margin {
                left: 10,
                right: 8,
                top: 8,
                bottom: 0,
            })
            .corner_radius(CornerRadius {
                nw: theme::R_LARGE,
                ne: theme::R_LARGE,
                sw: 0,
                se: 0,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    egui::ScrollArea::horizontal()
                        .max_width(ui.available_width() - 40.0)
                        .id_salt("editor-tab-scroll")
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for (i, tab) in self.editor.tabs.iter().enumerate() {
                                    let active = i == self.editor.active;
                                    let label = format!(
                                        "{}{}",
                                        tab.title,
                                        if tab.dirty() { " •" } else { "" }
                                    );
                                    let galley = ui.painter().layout_no_wrap(
                                        label,
                                        theme::display_font(12.5),
                                        if active {
                                            pal::TEXT.get()
                                        } else {
                                            pal::TEXT_DIM.get()
                                        },
                                    );
                                    let size = vec2(galley.size().x + 40.0, 30.0);
                                    let (rect, response) =
                                        ui.allocate_exact_size(size, Sense::click());
                                    let fill = if active {
                                        pal::BG_CARD.get()
                                    } else if response.hovered() {
                                        pal::BG_CONTROL_HOVER.get()
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    ui.painter().rect_filled(
                                        rect,
                                        CornerRadius {
                                            nw: 6,
                                            ne: 6,
                                            sw: 0,
                                            se: 0,
                                        },
                                        fill,
                                    );
                                    if active {
                                        ui.painter().line_segment(
                                            [
                                                rect.left_top() + vec2(6.0, 0.0),
                                                rect.right_top() - vec2(6.0, 0.0),
                                            ],
                                            Stroke::new(2.0_f32, pal::ACCENT),
                                        );
                                    }
                                    let error = tab.check.is_err();
                                    let dot = rect.left_center() + vec2(11.0, 0.0);
                                    ui.painter().circle_filled(
                                        dot,
                                        3.0,
                                        if error {
                                            pal::ERR
                                        } else if tab.text.trim().is_empty() {
                                            pal::LED_OFF
                                        } else {
                                            pal::OK
                                        },
                                    );
                                    ui.painter().galley(
                                        rect.left_center() + vec2(20.0, -galley.size().y / 2.0),
                                        galley,
                                        pal::TEXT.get(),
                                    );
                                    let x = egui::Rect::from_center_size(
                                        rect.right_center() - vec2(11.0, 0.0),
                                        vec2(14.0, 14.0),
                                    );
                                    let over_x = response
                                        .hover_pos()
                                        .map(|p| x.contains(p))
                                        .unwrap_or(false);
                                    if response.hovered() || active {
                                        if over_x {
                                            ui.painter().rect_filled(
                                                x,
                                                CornerRadius::same(3),
                                                pal::BG_CONTROL_ACTIVE,
                                            );
                                        }
                                        super::icons::paint(
                                            ui.painter(),
                                            x.shrink(3.0),
                                            super::icons::Icon::Close,
                                            pal::TEXT_DIM.get(),
                                        );
                                    }
                                    let response = response
                                        .on_hover_text(format!("{}\n{}", tab.owner, tab.title));
                                    if response.clicked() {
                                        if over_x {
                                            close = Some(i);
                                        } else {
                                            self.editor.active = i;
                                        }
                                    }
                                    if response.middle_clicked() {
                                        close = Some(i);
                                    }
                                }
                            });
                        });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if super::icons::button(
                            ui,
                            super::icons::Icon::Close,
                            "Hide the editor (open tabs are kept)",
                        )
                        .clicked()
                        {
                            hide = true;
                        }
                    });
                });
            });
        if hide {
            self.editor.open = false;
        }
        (close, false)
    }

    /// The language reference: everything expressions can read and call, filterable,
    /// with click-to-insert into the open editor.
    fn reference_window(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let can_insert = self.editor.open && !self.editor.tabs.is_empty();
        egui::Window::new("Expression Reference").id(Id::new("expression-reference")).open(&mut open).default_size([420.0, 560.0]).default_pos([980.0, 120.0]).show(ctx, |ui| {
            widgets::hint(ui, "Expressions are written in Rhai (rhai.rs). Click a name to insert it into the expression you are editing.");
            ui.add_space(6.0);
            ui.add(egui::TextEdit::singleline(&mut self.editor.reference_filter).hint_text("🔍 Search values and functions").desired_width(f32::INFINITY));
            ui.add_space(6.0);
            let filter = self.editor.reference_filter.trim().to_lowercase();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (section, blurb, items) in REFERENCE {
                    let matches: Vec<&(&str, &str)> = items.iter().filter(|(name, about)| filter.is_empty() || name.to_lowercase().contains(&filter) || about.to_lowercase().contains(&filter)).collect();
                    if matches.is_empty() {
                        continue;
                    }
                    ui.add_space(8.0);
                    widgets::caption(ui, section);
                    if !blurb.is_empty() {
                        widgets::hint(ui, *blurb);
                    }
                    ui.add_space(2.0);
                    for (name, about) in matches {
                        ui.horizontal_wrapped(|ui| {
                            let chip = egui::Button::new(RichText::new(*name).monospace().color(syntax::FUNCTION)).fill(pal::BG_FIELD).corner_radius(CornerRadius::same(4));
                            let r = ui.add_enabled(can_insert, chip).on_hover_text(if can_insert { "Insert at the cursor" } else { "Open an expression to insert this" });
                            if r.clicked() {
                                self.editor.insert = Some(insertion(name));
                            }
                            if !about.is_empty() {
                                ui.label(RichText::new(*about).size(11.5).color(pal::TEXT_DIM));
                            }
                        });
                    }
                }
            });
        });
        if !open {
            self.editor.show_reference = false;
        }
    }
}

/// The code area and its toolbar. Returns (apply, revert, toggle reference).
fn editor_body(ui: &mut Ui, tab: &mut Tab, insert: Option<String>) -> (bool, bool, bool) {
    let (mut apply, mut revert, mut reference) = (false, false, false);
    Frame::new()
        .inner_margin(Margin {
            left: 16,
            right: 16,
            top: 12,
            bottom: 14,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    widgets::caption(ui, &tab.owner);
                    ui.label(RichText::new(&tab.title).size(18.0).color(pal::TEXT));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let shortcut = ui.ctx().format_shortcut(&APPLY);
                    if ui
                        .add_enabled(
                            tab.dirty(),
                            egui::Button::new(
                                RichText::new(format!("Apply   {shortcut}")).color(Color32::WHITE),
                            )
                            .fill(pal::ACCENT)
                            .min_size(vec2(0.0, 26.0)),
                        )
                        .clicked()
                    {
                        apply = true;
                    }
                    if ui
                        .add_enabled(
                            tab.dirty(),
                            egui::Button::new("Revert").min_size(vec2(0.0, 26.0)),
                        )
                        .on_hover_text("Go back to the applied version")
                        .clicked()
                    {
                        revert = true;
                    }
                    if ui
                        .button("ƒ  Reference")
                        .on_hover_text("Values and functions expressions can use")
                        .clicked()
                    {
                        reference = true;
                    }
                });
            });
            if !tab.help.is_empty() {
                widgets::hint(ui, &tab.help);
            }
            ui.add_space(8.0);

            let legacy_height = if tab.legacy.is_some() { 34.0 } else { 0.0 };
            let code_height = (ui.available_height() - 40.0 - legacy_height).max(120.0);
            let editor_id = Id::new(("expr-text", format!("{:?}", tab.target)));
            Frame::new()
                .fill(pal::BG_WAVE)
                .corner_radius(CornerRadius::same(theme::R_MED))
                .stroke(Stroke::new(1.0_f32, pal::SEPARATOR_STRONG))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(editor_id.with("scroll"))
                        .max_height(code_height)
                        .min_scrolled_height(code_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let lines = tab.text.lines().count().max(1)
                                    + usize::from(tab.text.ends_with('\n'));
                                let numbers: String =
                                    (1..=lines).map(|n| format!("{n:>3}\n")).collect();
                                ui.label(
                                    RichText::new(numbers.trim_end())
                                        .font(theme::mono_font(12.5))
                                        .color(pal::TEXT_FAINT),
                                );
                                let mut layouter = |ui: &Ui, text: &str, wrap: f32| {
                                    let mut job = syntax::highlight(text);
                                    job.wrap.max_width = wrap;
                                    ui.fonts(|f| f.layout_job(job))
                                };
                                let output = egui::TextEdit::multiline(&mut tab.text)
                        .id(editor_id)
                        .code_editor()
                        .frame(false)
                        .lock_focus(true)
                        .desired_width(f32::INFINITY)
                        .desired_rows(18)
                        .hint_text("// Write Rhai here. Open the Reference for what is available.")
                        .layouter(&mut layouter)
                        .show(ui);
                                if let Some(snippet) = insert {
                                    insert_at_cursor(
                                        ui.ctx(),
                                        editor_id,
                                        &mut tab.text,
                                        output.state,
                                        &snippet,
                                    );
                                }
                            });
                        });
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| match (&tab.check, &tab.message) {
                (Err(e), _) => {
                    ui.label(RichText::new("⚠").color(pal::ERR));
                    ui.add(egui::Label::new(RichText::new(e).size(12.0).color(pal::ERR)).wrap());
                }
                (Ok(()), Some((ok, msg))) if !tab.dirty() => {
                    ui.label(RichText::new(if *ok { "✔" } else { "⚠" }).color(if *ok {
                        pal::OK
                    } else {
                        pal::WARN
                    }));
                    ui.label(RichText::new(msg).size(12.0).color(pal::TEXT_DIM));
                }
                (Ok(()), _) if tab.text.trim().is_empty() => {
                    widgets::hint(ui, "Empty: nothing will run.");
                }
                (Ok(()), _) => {
                    ui.label(RichText::new("✔").color(pal::OK));
                    ui.label(
                        RichText::new(if tab.dirty() {
                            "Compiles. Apply to use it."
                        } else {
                            "Compiles."
                        })
                        .size(12.0)
                        .color(pal::TEXT_DIM),
                    );
                }
            });
            if let Some(legacy) = &tab.legacy {
                egui::CollapsingHeader::new(
                    RichText::new("Original Clojure expression (Java version)")
                        .size(12.0)
                        .color(pal::TEXT_DIM),
                )
                .id_salt(editor_id.with("legacy"))
                .show(ui, |ui| {
                    widgets::hint(ui, "Kept for reference while porting; it does not run.");
                    let mut text = legacy.clone();
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .id_salt(editor_id.with("legacy-scroll"))
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut text)
                                    .code_editor()
                                    .interactive(false)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                });
            }
        });
    (apply, revert, reference)
}

/// Insert text at the editor's cursor (or the end) and move the cursor after it.
fn insert_at_cursor(
    ctx: &egui::Context,
    id: Id,
    text: &mut String,
    mut state: egui::text_edit::TextEditState,
    snippet: &str,
) {
    use egui::text::{CCursor, CCursorRange};
    let chars = text.chars().count();
    let at = state
        .cursor
        .char_range()
        .map(|r| r.primary.index.min(chars))
        .unwrap_or(chars);
    let byte = text
        .char_indices()
        .nth(at)
        .map(|(b, _)| b)
        .unwrap_or(text.len());
    text.insert_str(byte, snippet);
    let after = at + snippet.chars().count();
    state
        .cursor
        .set_char_range(Some(CCursorRange::one(CCursor::new(after))));
    state.store(ctx, id);
    ctx.memory_mut(|m| m.request_focus(id));
}

/// What to insert for a reference entry: calls get their parentheses.
fn insertion(name: &str) -> String {
    match name.find('(') {
        Some(i) => format!("{}(", &name[..i]),
        None => name.split_whitespace().next().unwrap_or(name).to_string(),
    }
}

/// A reference section: title, introduction, and (name, description) entries.
type RefSection = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

/// Everything expressions can use, grouped as in the user guide.
const REFERENCE: &[RefSection] = &[
    (
        "Player status",
        "In trigger and show expressions that respond to a player.",
        &[
            ("status", "the whole update, as a map"),
            ("device_number", ""),
            ("device_name", ""),
            ("address", ""),
            ("timestamp", ""),
            ("playing", ""),
            ("paused", ""),
            ("cued", ""),
            ("looping", ""),
            ("on_air", ""),
            ("synced", ""),
            ("tempo_master", ""),
            ("busy", ""),
            ("cdj", "true for players"),
            ("mixer", "true for mixers"),
            ("effective_tempo", "BPM after pitch"),
            ("track_bpm", ""),
            ("raw_bpm", ""),
            ("raw_pitch", ""),
            ("pitch_percent", ""),
            ("pitch_multiplier", ""),
            ("cue_countdown", "beats to the next cue"),
            ("cue_countdown_text", ""),
        ],
    ),
    (
        "Beats",
        "",
        &[
            ("beat_number", ""),
            ("bar_number", ""),
            ("beat_within_bar", "1–4"),
            ("bar_meaningful", ""),
            ("is_beat", "true when responding to a beat packet"),
        ],
    ),
    (
        "Track",
        "",
        &[
            ("rekordbox_id", ""),
            ("track_number", ""),
            ("track_source_player", ""),
            ("track_source_slot", ""),
            ("track_type", ""),
            ("track_metadata", "map of everything rekordbox knows"),
            ("track_title", ""),
            ("track_artist", ""),
            ("track_comment", ""),
            ("track_genre", ""),
            ("track_key", ""),
            ("track_label", ""),
            ("track_length", "seconds"),
            ("track_time_reached", "ms into the track"),
            ("next_cue", ""),
            ("previous_cue", ""),
        ],
    ),
    (
        "Triggers",
        "In trigger expressions.",
        &[
            ("trigger_index", ""),
            ("trigger_comment", ""),
            ("trigger_output", ""),
            ("trigger_message", ""),
            ("trigger_note", ""),
            ("trigger_channel", ""),
            ("trigger_enabled", ""),
            ("trigger_active", ""),
        ],
    ),
    (
        "Shows",
        "In show track and cue expressions.",
        &[
            ("track", "signature, title and artist"),
            ("cue", "the cue's details"),
            ("show_locals", "state shared by the show"),
        ],
    ),
    (
        "State",
        "Keep values between expressions. Also .get, .set, .increment, .remove and .keys.",
        &[
            ("locals[\"key\"]", "this trigger or track only"),
            ("globals[\"key\"]", "shared by everything"),
            ("globals[\"use_fixed_sync_bpm\"]", "override the sync tempo"),
        ],
    ),
    (
        "MIDI and network",
        "",
        &[
            ("midi_note_on(out, note, vel, ch)", ""),
            ("midi_note_off(out, note, ch)", ""),
            ("midi_cc(out, cc, value, ch)", ""),
            ("midi_send(out, [bytes])", "raw MIDI bytes"),
            ("midi_outputs()", "names of the MIDI outputs"),
            ("osc_send(host, port, address, args)", ""),
            ("udp_send(host, port, text)", ""),
            ("tcp_send(host, port, text)", ""),
        ],
    ),
    (
        "Players and Link",
        "",
        &[
            ("send_sync_mode(player, bool)", ""),
            ("appoint_tempo_master(player)", ""),
            ("fader_start([start], [stop])", "start or stop players"),
            ("send_on_air([channels])", ""),
            ("set_link_tempo(bpm)", "through Carabiner"),
            ("playback_time(player)", "ms into the track"),
            ("attach_metadata_archive(slot, path)", "Opus Quad"),
            ("detach_metadata_archive(slot)", "Opus Quad"),
            ("start_recording()", "record the set (Set Recorder)"),
            ("stop_recording()", "finish the recording"),
        ],
    ),
    (
        "Utilities",
        "",
        &[
            ("now_ms()", ""),
            ("sleep_ms(ms)", ""),
            ("format_time(ms)", "mm:ss"),
            ("log_info(text)", "also log_warn, log_error, log_debug"),
            ("print(text)", "to the log"),
        ],
    ),
];

/// Rhai syntax highlighting in Xcode's colors, dark or light to match.
mod syntax {
    use super::theme::{self, Token};
    use eframe::egui::{text::LayoutJob, Color32, TextFormat};

    const fn t(dark: (u8, u8, u8), light: (u8, u8, u8)) -> Token {
        Token::new(
            Color32::from_rgb(dark.0, dark.1, dark.2),
            Color32::from_rgb(light.0, light.1, light.2),
        )
    }

    pub const PLAIN: Token = t((0xff, 0xff, 0xff), (0x1d, 0x1d, 0x1f));
    pub const KEYWORD: Token = t((0xfc, 0x5f, 0xa3), (0x9b, 0x23, 0x93));
    pub const STRING: Token = t((0xfc, 0x6a, 0x5d), (0xc4, 0x1a, 0x16));
    pub const NUMBER: Token = t((0xd0, 0xbf, 0x69), (0x1c, 0x00, 0xcf));
    pub const COMMENT: Token = t((0x6c, 0x79, 0x86), (0x5d, 0x6c, 0x79));
    pub const FUNCTION: Token = t((0x67, 0xb7, 0xa4), (0x32, 0x6d, 0x74));
    pub const VALUE: Token = t((0xa1, 0x67, 0xe6), (0x6c, 0x36, 0xa9));

    const KEYWORDS: &[&str] = &[
        "let", "const", "fn", "if", "else", "while", "loop", "for", "in", "return", "break",
        "continue", "true", "false", "switch", "import", "export", "as", "private", "this",
        "throw", "try", "catch", "do", "until",
    ];
    const VALUES: &[&str] = &["status", "locals", "globals", "show_locals", "track", "cue"];

    fn push(job: &mut LayoutJob, text: &str, color: Token) {
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: theme::mono_font(12.5),
                color: color.get(),
                ..Default::default()
            },
        );
    }

    /// Lay out Rhai source with colors.
    pub fn highlight(src: &str) -> LayoutJob {
        let mut job = LayoutJob::default();
        let bytes = src.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let rest = &src[i..];
            let (len, color) = if rest.starts_with("//") {
                (rest.find('\n').unwrap_or(rest.len()), COMMENT)
            } else if let Some(body) = rest.strip_prefix("/*") {
                (
                    body.find("*/").map(|e| e + 4).unwrap_or(rest.len()),
                    COMMENT,
                )
            } else if rest.starts_with('"') || rest.starts_with('`') {
                let quote = rest.as_bytes()[0];
                let mut j = 1;
                while j < rest.len() && rest.as_bytes()[j] != quote {
                    j += if rest.as_bytes()[j] == b'\\' { 2 } else { 1 };
                }
                ((j + 1).min(rest.len()), STRING)
            } else if rest.as_bytes()[0].is_ascii_digit() {
                (
                    rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '_'))
                        .unwrap_or(rest.len()),
                    NUMBER,
                )
            } else if rest.starts_with(|c: char| c.is_alphabetic() || c == '_') {
                let len = rest
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                let word = &rest[..len];
                let color = if KEYWORDS.contains(&word) {
                    KEYWORD
                } else if rest[len..].trim_start().starts_with('(') {
                    FUNCTION
                } else if VALUES.contains(&word) {
                    VALUE
                } else {
                    PLAIN
                };
                (len, color)
            } else {
                (rest.chars().next().map(char::len_utf8).unwrap_or(1), PLAIN)
            };
            push(&mut job, &rest[..len], color);
            i += len;
        }
        job
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn colors(src: &str) -> Vec<(String, Color32)> {
            let job = highlight(src);
            job.sections
                .iter()
                .map(|s| (job.text[s.byte_range.clone()].to_string(), s.format.color))
                .filter(|(t, _)| !t.trim().is_empty())
                .collect()
        }

        #[test]
        fn highlights_rhai() {
            let c = colors("let x = 42; // hi\nmidi_cc(\"out\", 1)");
            assert_eq!(c[0], ("let".into(), KEYWORD.get()));
            assert_eq!(c[3], ("42".into(), NUMBER.get()));
            assert!(c.contains(&("// hi".into(), COMMENT.get())));
            assert!(c.contains(&("midi_cc".into(), FUNCTION.get())));
            assert!(c.contains(&("\"out\"".into(), STRING.get())));
            // The text is reproduced exactly.
            let src = "a /* b */ \"c\\\"d\" é";
            assert_eq!(highlight(src).text, src);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Editors, ExprTarget, Tab};

    fn tab(target: ExprTarget) -> Tab {
        Tab {
            target,
            title: String::new(),
            owner: String::new(),
            help: String::new(),
            text: String::new(),
            saved: String::new(),
            legacy: None,
            check: Ok(()),
            checked: None,
            message: None,
        }
    }

    fn track(show: usize) -> ExprTarget {
        ExprTarget::Track {
            show,
            signature: "sig".into(),
            kind: "loaded".into(),
        }
    }

    fn cue(show: usize) -> ExprTarget {
        ExprTarget::Cue {
            show,
            signature: "sig".into(),
            uuid: "cue".into(),
            kind: "entered".into(),
        }
    }

    fn targets(e: &Editors) -> Vec<ExprTarget> {
        e.tabs.iter().map(|t| t.target.clone()).collect()
    }

    #[test]
    fn closing_a_show_moves_later_show_tabs_down() {
        let mut e = Editors::default();
        for target in [
            track(0),
            track(1),
            cue(2),
            ExprTarget::Global("setup".into()),
        ] {
            e.tabs.push(tab(target));
        }
        e.show_closed(0);
        assert_eq!(
            targets(&e),
            vec![
                track(usize::MAX),
                track(0),
                cue(1),
                ExprTarget::Global("setup".into()),
            ]
        );
        // A tab on a closed show keeps pointing nowhere as more shows close.
        e.show_closed(0);
        assert_eq!(
            targets(&e)[..3],
            [track(usize::MAX), track(usize::MAX), cue(0)]
        );
    }

    #[test]
    fn closing_a_later_show_leaves_earlier_tabs_alone() {
        let mut e = Editors::default();
        e.tabs.push(tab(track(0)));
        e.tabs.push(tab(cue(2)));
        e.show_closed(1);
        assert_eq!(targets(&e), vec![track(0), cue(1)]);
    }

    #[test]
    fn unapplied_edits_are_noticed_in_any_tab() {
        let mut e = Editors::default();
        e.tabs.push(tab(track(0)));
        assert!(!e.has_unapplied());
        e.tabs.push(Tab {
            text: "x".into(),
            ..tab(cue(0))
        });
        assert!(e.has_unapplied());
    }
}
