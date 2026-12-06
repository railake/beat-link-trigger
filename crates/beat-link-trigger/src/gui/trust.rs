//! Reviewing expressions that came from someone else's trigger or show file.
//!
//! Expressions that have not been approved do not run (see [`crate::trust`]). This
//! points them out with a banner, opens a review sheet when a newly opened file
//! brings some, and turns them on only when the user says so.

use super::theme::{pal, R_LARGE};
use super::{widgets, Gui};
use crate::trust::{self, ExpressionTrust, PendingExpression, TRIGGERS_OWNER};
use eframe::egui::{
    self, vec2, Align2, CornerRadius, Frame, Id, Label, Margin, RichText, Stroke,
};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// How often to look for unapproved expressions.
const RECHECK: Duration = Duration::from_secs(1);

const EXPLANATION: &str = "These came from a file that Beat Link Trigger hasn't seen \
before, or were changed outside it. Expressions run on this computer: they can send \
messages to any address on your networks, send MIDI, and control your players. Only \
turn them on if you trust whoever made the file. Until then they don't run, and \
everything else in the file works as usual.";

#[derive(Clone, Default)]
struct Review {
    checked: Option<Instant>,
    pending: Vec<PendingExpression>,
    /// Sources the user chose to keep off this session: no banner for them.
    kept_off: BTreeSet<String>,
    open: bool,
}

impl Gui {
    /// Point out expressions that are turned off until approved, and let the user
    /// review them and turn them on.
    pub(super) fn trust_ui(&mut self, ctx: &egui::Context) {
        let Some(trust) = self.app.expressions.trust() else {
            return;
        };
        let id = Id::new("expression-trust");
        let mut review: Review = ctx.data_mut(|d| d.get_temp(id)).unwrap_or_default();
        if review.checked.is_none_or(|t| t.elapsed() >= RECHECK) {
            let pending = self.unapproved_expressions(&trust);
            // A file just brought new ones: ask straight away.
            if pending
                .iter()
                .any(|p| !review.pending.contains(p) && !review.kept_off.contains(&p.source))
            {
                review.open = true;
            }
            review.pending = pending;
            review.checked = Some(Instant::now());
        }
        let waiting: Vec<PendingExpression> = review
            .pending
            .iter()
            .filter(|p| !review.kept_off.contains(&p.source))
            .cloned()
            .collect();
        if waiting.is_empty() {
            review.open = false;
        } else if review.open {
            match review_sheet(ctx, id, &waiting) {
                Some(true) => {
                    self.approve_expressions(&trust, &waiting);
                    review.open = false;
                    review.checked = None;
                }
                Some(false) => {
                    review.kept_off.extend(waiting.iter().map(|p| p.source.clone()));
                    review.open = false;
                }
                None => {}
            }
        } else if banner(ctx, id, &waiting) {
            review.open = true;
        }
        ctx.data_mut(|d| d.insert_temp(id, review));
    }

    fn unapproved_expressions(&self, trust: &ExpressionTrust) -> Vec<PendingExpression> {
        let settings = self.app.current_settings();
        let shows = self.app.shows.read().clone();
        let reads: Vec<_> = shows.iter().map(|r| (r.title(), r.show.read())).collect();
        trust::unapproved(
            trust,
            &settings,
            reads.iter().map(|(title, show)| (title.clone(), &**show)),
        )
    }

    /// Approve expressions and compile them where they live.
    fn approve_expressions(&mut self, trust: &ExpressionTrust, pending: &[PendingExpression]) {
        // Approved for this session even if saving fails.
        if let Err(e) = trust.approve(pending.iter().map(|p| p.source.as_str())) {
            self.err(format!(
                "Turned the expressions on, but couldn't remember that for next time: {e}"
            ));
        }
        if pending.iter().any(|p| p.owner == TRIGGERS_OWNER) {
            self.app.apply_settings(self.app.current_settings());
        }
        for runner in self.app.shows.read().clone() {
            let title = runner.title();
            if pending.iter().any(|p| p.owner == title) {
                runner.recompile_after_approval();
            }
        }
        self.ok(format!(
            "Turned on {}.",
            count(pending.len(), "expression", "expressions")
        ));
    }
}

/// The reminder that some expressions are off. True when Review is clicked.
fn banner(ctx: &egui::Context, id: Id, waiting: &[PendingExpression]) -> bool {
    let mut clicked = false;
    egui::Area::new(id.with("banner"))
        .anchor(Align2::CENTER_TOP, vec2(0.0, 64.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            Frame::new()
                .fill(pal::BG_POPOVER.get())
                .stroke(Stroke::new(1.0_f32, pal::WARN.get()))
                .corner_radius(CornerRadius::same(R_LARGE))
                .inner_margin(Margin::symmetric(14, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Expressions off").strong().color(pal::WARN));
                        ui.label(
                            RichText::new(format!(
                                "{} from {} won't run until you review them.",
                                count(waiting.len(), "expression", "expressions"),
                                owners(waiting)
                            ))
                            .color(pal::TEXT),
                        );
                        clicked = ui.button("Review…").clicked();
                    });
                });
        });
    clicked
}

/// The review sheet. Some(true) to turn the expressions on, Some(false) to keep
/// them off, None while undecided.
fn review_sheet(ctx: &egui::Context, id: Id, waiting: &[PendingExpression]) -> Option<bool> {
    let mut decision = None;
    let modal = egui::Modal::new(id.with("sheet"))
        .frame(
            Frame::new()
                .fill(pal::BG_CARD.get())
                .corner_radius(CornerRadius::same(R_LARGE))
                .inner_margin(Margin::same(20))
                .stroke(Stroke::new(1.0_f32, pal::SEPARATOR)),
        )
        .show(ctx, |ui| {
            ui.set_width(580.0);
            ui.label(
                RichText::new(format!("Turn on expressions from {}?", owners(waiting)))
                    .size(17.0)
                    .color(pal::TEXT),
            );
            ui.add_space(4.0);
            ui.add(Label::new(RichText::new(EXPLANATION).color(pal::TEXT_DIM)).wrap());
            ui.add_space(10.0);
            egui::ScrollArea::vertical()
                .max_height(340.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let mut owner = None;
                    for (i, p) in waiting.iter().enumerate() {
                        if owner != Some(&p.owner) {
                            owner = Some(&p.owner);
                            ui.add_space(4.0);
                            ui.label(RichText::new(&p.owner).strong().color(pal::TEXT));
                        }
                        egui::CollapsingHeader::new(&p.description)
                            .id_salt(id.with(("expression", i)))
                            .default_open(waiting.len() <= 3)
                            .show(ui, |ui| {
                                let mut source = p.source.as_str();
                                ui.add(
                                    egui::TextEdit::multiline(&mut source)
                                        .code_editor()
                                        .desired_rows(1)
                                        .desired_width(f32::INFINITY),
                                );
                            });
                    }
                });
            ui.add_space(16.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // No Enter shortcut: turning code on should take a deliberate click.
                if widgets::primary_button(ui, "Turn On Expressions").clicked() {
                    decision = Some(true);
                }
                if ui.button("Keep Them Off").clicked() {
                    decision = Some(false);
                }
            });
        });
    if modal.should_close() && decision.is_none() {
        decision = Some(false);
    }
    decision
}

/// "Triggers", "Triggers and Break Buddy", "A, B and C".
fn owners(pending: &[PendingExpression]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for p in pending {
        if !names.contains(&p.owner.as_str()) {
            names.push(&p.owner);
        }
    }
    match names.as_slice() {
        [] => String::new(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}
