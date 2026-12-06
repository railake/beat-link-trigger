//! The Triggers page. Ready-made features come first, as one-tap pads in three
//! groups: Decks, Lights & Visuals, and Tempo & Recording (see [`crate::features`]).
//! Below them are the user's own triggers, each shown as the sentence it amounts
//! to. New ones start by asking what you want; opening one shows the sentence
//! editor (see [`super::rule_editor`]). Also the Shared Code page.

use super::dialogs::{Confirm, ConfirmAction};
use super::editor::ExprTarget;
use super::rule_editor::{self, RuleEdit, Surroundings};
use super::theme::{self, pal};
use super::widgets::{self, Led, Segment};
use super::{Gui, Page};
use crate::app::App;
use crate::config::{EnabledMode, TriggerConfig};
use crate::expressions::{GLOBAL_EXPRESSIONS, TRIGGER_EXPRESSIONS};
use crate::features::{self, Feature, Section, DECKS, PHRASE_CHOICES};
use crate::outputs::VIRTUAL_OUTPUT_NAME;
use crate::rules::{self, Starter};
use crate::triggers::TriggerView;
use eframe::egui::{
    self, pos2, vec2, Align, Color32, CornerRadius, Frame, Key, Layout, Margin, Rect, RichText,
    Sense, Stroke, Ui, UiBuilder,
};
use std::time::Duration;

#[derive(Default)]
pub struct TriggerPage {
    /// The uuid of the trigger open in the editor; None shows the overview.
    pub selected: Option<String>,
    /// The MIDI connection the Lights & Visuals features send to.
    lights_output: Option<String>,
    /// Whether the open trigger shows its custom code.
    show_code: bool,
    /// Whether the "what do you want?" picker is open instead of the overview.
    picking_new: bool,
    /// Whether the Lights section shows the full MIDI connection picker.
    lights_advanced: bool,
}

impl TriggerPage {
    /// Open the picker that asks what the new trigger should do.
    pub fn add_new(&mut self, _app: &App) {
        self.selected = None;
        self.picking_new = true;
        self.show_code = false;
    }

    fn open_new(&mut self, app: &App, config: TriggerConfig) {
        self.picking_new = false;
        self.selected = Some(config.uuid.clone());
        self.show_code = false;
        app.triggers.add(config);
    }
}

/// How long a pad stays lit after its trigger fires.
const FLASH: Duration = Duration::from_millis(160);
/// How long a Test button holds a light on.
const TEST_LIGHT: Duration = Duration::from_millis(250);
const TILE_HEIGHT: f32 = 136.0;
const TILE_MIN_WIDTH: f32 = 236.0;
const TILE_GAP: f32 = 10.0;
const ROW_HEIGHT: f32 = 54.0;
/// The widest the overview and editor grow.
const PAGE_MAX_WIDTH: f32 = 1180.0;

/// Expression kinds that do things (rather than decide whether to).
const ACTION_CODE: [&str; 4] = ["activation", "deactivation", "beat", "tracked"];

/// The expressions of a trigger that run as actions.
fn action_code(c: &TriggerConfig) -> Vec<&'static str> {
    ACTION_CODE
        .iter()
        .copied()
        .filter(|k| !c.expression(k).trim().is_empty())
        .collect()
}

fn has_code(c: &TriggerConfig) -> bool {
    c.expressions.values().any(|s| !s.trim().is_empty())
}

fn flashing(v: &TriggerView) -> bool {
    v.last_fired
        .map(|(at, _)| at.elapsed() < FLASH)
        .unwrap_or(false)
}

fn led_state(v: &TriggerView) -> Led {
    if !rules::is_on(&v.config) {
        Led::Off
    } else if v.tripped || flashing(v) {
        Led::Lit
    } else {
        Led::Armed
    }
}

fn deck_list(decks: &[u8]) -> String {
    let names: Vec<String> = decks.iter().map(|d| d.to_string()).collect();
    match names.len() {
        1 => format!("Deck {}", names[0]),
        _ => format!("Decks {}", names.join(", ")),
    }
}

/// What a trigger is doing right now, in words, and the color to show it in.
fn state_text(v: &TriggerView) -> (String, Color32) {
    let c = &v.config;
    if !rules::is_on(c) {
        return ("Off".into(), pal::TEXT_FAINT.get());
    }
    if !v.active_decks.is_empty() && (v.tripped || c.players == crate::config::PlayerChoice::Each) {
        return (
            format!("Active on {}", deck_list(&v.active_decks)),
            pal::OK.get(),
        );
    }
    if v.tripped {
        return (
            v.tracking
                .map(|n| format!("Active on Deck {n}"))
                .unwrap_or_else(|| "Active".into()),
            pal::OK.get(),
        );
    }
    if !c.event.is_state() && v.fire_count > 0 {
        let times = if v.fire_count == 1 {
            "once".to_string()
        } else {
            format!("{} times", v.fire_count)
        };
        let deck = v
            .last_fired
            .and_then(|(_, d)| d)
            .map(|d| format!(", last on Deck {d}"))
            .unwrap_or_default();
        return (
            format!("Fired {times}{deck}"),
            if flashing(v) {
                pal::OK.get()
            } else {
                pal::TEXT_DIM.get()
            },
        );
    }
    if let Some(b) = &v.blocked_by {
        return (format!("Waiting until {b}"), pal::TEXT_DIM.get());
    }
    ("Armed".into(), pal::TEXT_DIM.get())
}

fn trigger_name(c: &TriggerConfig) -> String {
    if c.comment.trim().is_empty() {
        rules::when_text(c)
    } else {
        c.comment.clone()
    }
}

/// The problem to show for a trigger, if it has one: what went wrong last time it
/// fired, a MIDI connection that has gone away, or settings to finish.
fn problem(v: &TriggerView, outputs: &[String]) -> Option<(String, Color32)> {
    if let Some(e) = &v.last_error {
        return Some((e.clone(), pal::ERR.get()));
    }
    for a in &v.config.actions {
        if let Some(Some(o)) = a.midi_output() {
            if !outputs.contains(o) {
                return Some((format!("{o} isn't connected."), pal::ERR.get()));
            }
        }
    }
    rules::problems(&v.config)
        .into_iter()
        .next()
        .map(|p| (p, pal::WARN.get()))
}

/// The color of a feature's pad.
fn feature_color(f: Feature) -> Color32 {
    match f {
        Feature::AutoMaster => pal::MASTER,
        Feature::AutoSync => pal::SYNC,
        Feature::AutoOnAir | Feature::OnAirLights => pal::ON_AIR,
        Feature::PlayNext => pal::PLAY,
        Feature::BeatFlash => pal::PHRASE_BUILD,
        Feature::BarFlash => pal::TILE_PINK,
        Feature::PhraseFlash => pal::PHRASE_GROOVE,
        Feature::MidiClock => pal::TILE_VIOLET,
        Feature::AutoRecord => pal::TILE_RED,
    }
}

/// A feature and the triggers it is made of.
struct FeatureState<'a> {
    feature: Feature,
    parts: Vec<&'a TriggerView>,
}

impl FeatureState<'_> {
    fn on(&self) -> bool {
        self.parts.iter().any(|v| rules::is_on(&v.config))
    }

    fn lit(&self) -> bool {
        self.on()
            && self
                .parts
                .iter()
                .any(|v| rules::is_on(&v.config) && (v.tripped || flashing(v)))
    }

    fn first(&self) -> Option<&TriggerView> {
        self.parts.first().copied()
    }

    fn problem(&self, outputs: &[String]) -> Option<(String, Color32)> {
        let on: Vec<&TriggerView> = self
            .parts
            .iter()
            .copied()
            .filter(|v| rules::is_on(&v.config))
            .collect();
        // Point at the picker on the page rather than naming the setting.
        let unsent =
            self.feature.uses_midi() && on.iter().any(|v| features::output(&v.config).is_none());
        if unsent && on.iter().all(|v| v.last_error.is_none()) {
            let text = if self.feature.section() == Section::Lights {
                "Waiting for a MIDI connection for the lights."
            } else {
                "Choose the gear to send it to."
            };
            return Some((text.into(), pal::WARN.get()));
        }
        on.into_iter().find_map(|v| problem(v, outputs))
    }
}

/// Something done on the overview, applied once it is drawn.
enum Op {
    Feature(Feature, bool),
    /// Turn on one Beat Lights mode and turn the other two off.
    PulseMode(Feature),
    Update(usize, TriggerConfig),
    TestLight(Option<String>, u8),
    CopyFeature(Feature),
    LightsOutput(Option<String>),
    Go(Page),
    Open(String),
    New,
    Starter(Starter),
    CancelNew,
    Switch(TriggerView, bool),
    Try(usize, bool),
    Duplicate(TriggerConfig),
    Delete(TriggerView),
    RescanMidi,
    LightsAdvanced(bool),
}

impl Gui {
    pub(super) fn triggers_page(&mut self, ui: &mut Ui) {
        let views = self.app.triggers.views();
        if let Some(uuid) = &self.triggers.selected {
            if !views.iter().any(|v| &v.config.uuid == uuid) {
                self.triggers.selected = None;
            }
        }
        if views.iter().any(|v| {
            v.tripped
                || v.last_fired
                    .map(|(at, _)| at.elapsed() < FLASH * 2)
                    .unwrap_or(false)
        }) {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
        let open = self
            .triggers
            .selected
            .as_ref()
            .and_then(|u| views.iter().find(|v| &v.config.uuid == u))
            .cloned();
        match open {
            Some(v) => {
                self.triggers.picking_new = false;
                self.trigger_editor(ui, &v);
            }
            None if self.triggers.picking_new => self.new_trigger_picker(ui),
            None => self.triggers_overview(ui, &views),
        }
    }

    // ------------------------------------------------------------------ overview

    fn triggers_overview(&mut self, ui: &mut Ui, views: &[TriggerView]) {
        let mut ops = Vec::new();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                widgets::page_title(
                    ui,
                    "Triggers",
                    "Tap a pad — MASTER, SYNC, lights, clock. Build your own only when a pad isn't enough.",
                )
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let shortcut = ui.ctx().format_shortcut(&super::NEW_TRIGGER);
                if widgets::primary_button(ui, "+ Custom")
                    .on_hover_text(format!(
                        "Make your own rule — starts by asking what you want ({shortcut})"
                    ))
                    .clicked()
                {
                    ops.push(Op::New);
                }
            });
        });
        ui.add_space(8.0);
        let lights_output = self.lights_output(views);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let width = ui.available_width().min(PAGE_MAX_WIDTH);
                ui.set_max_width(width);
                for section in Section::ALL {
                    self.feature_section(ui, section, views, &lights_output, &mut ops);
                }
                self.my_triggers(ui, views, &mut ops);
                ui.add_space(16.0);
            });
        self.apply(ops, views);
    }

    /// Ask what the new trigger should do, then open the sentence editor.
    fn new_trigger_picker(&mut self, ui: &mut Ui) {
        let mut ops = Vec::new();
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("‹ Triggers").size(14.0).color(pal::ACCENT))
                        .frame(false),
                )
                .clicked()
                || (ui.input(|i| i.key_pressed(Key::Escape))
                    && !ui
                        .ctx()
                        .memory(|m| m.focused().is_some() || m.any_popup_open()))
            {
                ops.push(Op::CancelNew);
            }
        });
        ui.add_space(4.0);
        widgets::page_title(
            ui,
            "What should happen?",
            "Pick a starting point. You can change every part of it next.",
        );
        ui.add_space(12.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(PAGE_MAX_WIDTH.min(720.0));
                for starter in Starter::ALL {
                    let response = widgets::card().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(starter.title())
                                        .size(15.0)
                                        .strong()
                                        .color(pal::TEXT),
                                );
                                ui.add_space(2.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(starter.blurb())
                                            .size(12.0)
                                            .color(pal::TEXT_DIM),
                                    )
                                    .wrap(),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new("›").size(20.0).color(pal::TEXT_FAINT));
                            });
                        });
                    });
                    let sense = ui.interact(
                        response.response.rect,
                        ui.id().with(("starter", starter.title())),
                        Sense::click(),
                    );
                    if sense.hovered() {
                        ui.painter().rect_stroke(
                            response.response.rect,
                            CornerRadius::same(theme::R_LARGE),
                            Stroke::new(1.5_f32, pal::ACCENT.get()),
                            egui::StrokeKind::Outside,
                        );
                    }
                    if sense.clicked() {
                        ops.push(Op::Starter(starter));
                    }
                    ui.add_space(8.0);
                }
            });
        self.apply(ops, &[]);
    }

    /// The connection the light features send to: the one they already use, our
    /// virtual source, or another software port.
    fn lights_output(&mut self, views: &[TriggerView]) -> Option<String> {
        let _ = self.app.outputs.midi.ensure_virtual();
        if self.triggers.lights_output.is_none() {
            let used = views
                .iter()
                .filter(|v| {
                    Feature::of(&v.config)
                        .map(|(f, _)| f.section() == Section::Lights)
                        .unwrap_or(false)
                })
                .find_map(|v| features::output(&v.config));
            self.triggers.lights_output =
                used.or_else(|| features::suggested_output(&self.midi_outputs));
        }
        self.triggers.lights_output.clone()
    }

    fn feature_section(
        &mut self,
        ui: &mut Ui,
        section: Section,
        views: &[TriggerView],
        lights_output: &Option<String>,
        ops: &mut Vec<Op>,
    ) {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            widgets::caption(ui, section.title());
            if section == Section::Lights {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if self.triggers.lights_advanced || !self.using_our_lights(lights_output) {
                        if widgets::icon_button(ui, "⟳", "Look for MIDI connections again")
                            .clicked()
                        {
                            ops.push(Op::RescanMidi);
                        }
                        let mut chosen = lights_output.clone();
                        if output_picker(
                            ui,
                            "lights-output",
                            &mut chosen,
                            &self.midi_outputs,
                            190.0,
                        ) {
                            ops.push(Op::LightsOutput(chosen));
                        }
                        ui.label(RichText::new("Send to").color(pal::TEXT_DIM))
                            .on_hover_text(LIGHTS_HELP);
                    } else if ui
                        .small_button("Send elsewhere…")
                        .on_hover_text(LIGHTS_HELP)
                        .clicked()
                    {
                        ops.push(Op::LightsAdvanced(true));
                    }
                });
            }
        });
        if section == Section::Lights {
            self.lights_hint(ui, lights_output, ops);
        }
        ui.add_space(4.0);

        // Lights fold Beat/Bar/Phrase into one pad; other sections list each feature.
        let states: Vec<FeatureState<'_>> = Feature::ALL
            .into_iter()
            .filter(|f| f.section() == section)
            .filter(|f| section != Section::Lights || !f.is_pulse())
            .map(|feature| FeatureState {
                feature,
                parts: feature
                    .uuids()
                    .iter()
                    .filter_map(|u| views.iter().find(|v| &v.config.uuid == u))
                    .collect(),
            })
            .collect();
        let pulse = section == Section::Lights;
        let link_tile = section == Section::TempoAndRecording;
        let count = states.len() + usize::from(pulse) + usize::from(link_tile);
        let width = ui.available_width();
        let columns = ((width + TILE_GAP) / (TILE_MIN_WIDTH + TILE_GAP))
            .floor()
            .clamp(1.0, 4.0) as usize;
        let tile_width = (width - TILE_GAP * (columns as f32 - 1.0)) / columns as f32;
        let mut index = 0;
        while index < count {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = TILE_GAP;
                for _ in 0..columns {
                    if index >= count {
                        break;
                    }
                    if pulse && index == 0 {
                        self.pulse_tile(ui, views, tile_width, lights_output, ops);
                    } else {
                        let state_index = index - usize::from(pulse);
                        match states.get(state_index) {
                            Some(state) => self.feature_tile(ui, state, tile_width, lights_output, ops),
                            None => self.link_tile(ui, tile_width, ops),
                        }
                    }
                    index += 1;
                }
            });
            ui.add_space(TILE_GAP);
        }
    }

    /// One pad for Beat / Bar / Phrase lights, with a mode switch instead of three pads.
    fn pulse_tile(
        &self,
        ui: &mut Ui,
        views: &[TriggerView],
        width: f32,
        lights_output: &Option<String>,
        ops: &mut Vec<Op>,
    ) {
        let modes: Vec<FeatureState<'_>> = features::PULSE_FEATURES
            .into_iter()
            .map(|feature| FeatureState {
                feature,
                parts: feature
                    .uuids()
                    .iter()
                    .filter_map(|u| views.iter().find(|v| &v.config.uuid == u))
                    .collect(),
            })
            .collect();
        let on_modes: Vec<Feature> = modes.iter().filter(|s| s.on()).map(|s| s.feature).collect();
        // Heal files that still have more than one pulse mode armed from before
        // Beat Lights was a single pad.
        if on_modes.len() > 1 {
            if let Some(keep) = features::active_pulse(&on_modes) {
                ops.push(Op::PulseMode(keep));
            }
        }
        let active = features::active_pulse(&on_modes).unwrap_or(Feature::BeatFlash);
        let state = modes.iter().find(|s| s.feature == active).expect("pulse mode");
        let on = state.on();
        let lit = state.lit();
        let color = feature_color(active);
        let (rect, bg) = ui.allocate_exact_size(vec2(width, TILE_HEIGHT), Sense::click());
        let bg_clicked = bg.clicked();
        paint_tile(ui, rect, color, on, lit, bg.hovered());
        bg.on_hover_text("Flash a light with the MASTER deck's beat, bar or phrase.\n\nTap to turn on or off.")
            .context_menu(|ui| {
                if on && ui.button("Try it").clicked() {
                    for v in &state.parts {
                        ops.push(Op::Try(v.index, true));
                    }
                    ui.close_menu();
                }
                if ui
                    .button("Make an editable copy")
                    .on_hover_text("Copies this mode into Custom, where every part can be changed")
                    .clicked()
                {
                    ops.push(Op::CopyFeature(active));
                    ui.close_menu();
                }
            });
        let inner = rect.shrink2(vec2(14.0, 12.0));
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min))
                .id_salt("pulse-lights"),
        );
        child.horizontal(|ui| {
            pad(ui, color, on, lit);
            ui.label(
                RichText::new("Beat Lights")
                    .size(14.5)
                    .strong()
                    .color(if on { pal::TEXT } else { pal::TEXT_DIM }),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(if on { "On" } else { "Off" })
                        .size(11.5)
                        .color(if on { color } else { pal::TEXT_FAINT.get() }),
                );
            });
        });
        child.add_space(2.0);
        child.add(
            egui::Label::new(
                RichText::new("Flash with the MASTER deck — pick Beat, Bar or Phrase.")
                    .size(11.5)
                    .color(pal::TEXT_DIM),
            )
            .wrap(),
        );
        let mut options_clicked = false;
        child.with_layout(Layout::bottom_up(Align::Min), |ui| {
            if let Some((text, color)) = on.then(|| state.problem(&self.midi_outputs)).flatten() {
                ui.add(egui::Label::new(RichText::new(text.clone()).size(11.0).color(color)).truncate())
                    .on_hover_text(text);
            }
            let row = ui.horizontal(|ui| {
                let before = ops.len();
                let mut mode = active;
                let labels: Vec<&'static str> = features::PULSE_FEATURES
                    .iter()
                    .filter_map(|f| f.pulse_mode_label())
                    .collect();
                let segments: Vec<Segment<'_, Feature>> = features::PULSE_FEATURES
                    .iter()
                    .zip(labels.iter())
                    .map(|(f, l)| Segment::new(*f, *l))
                    .collect();
                // Changing the mode always goes through PulseMode so the other two
                // are switched off, whether the pad was already on or not.
                if widgets::segmented(ui, "pulse-mode", &mut mode, &segments) && mode != active {
                    ops.push(Op::PulseMode(mode));
                }
                if on {
                    if ui.button("Test").on_hover_text("Flash it now, for MIDI Learn").clicked() {
                        ops.push(Op::TestLight(
                            lights_output.clone(),
                            active.note(None).unwrap_or_default(),
                        ));
                    }
                    // Phrase length only for the mode that is already on — not the
                    // mode the user just picked this frame (that still needs applying).
                    if active == Feature::PhraseFlash {
                        if let Some(v) = state.first() {
                            let mut bars = features::phrase_bars(&v.config);
                            let bar_labels: Vec<String> =
                                PHRASE_CHOICES.iter().map(|b| b.to_string()).collect();
                            let bar_segs: Vec<Segment<'_, u8>> = PHRASE_CHOICES
                                .iter()
                                .zip(bar_labels.iter())
                                .map(|(b, l)| Segment::new(*b, l.as_str()))
                                .collect();
                            if widgets::segmented(ui, "phrase-bars", &mut bars, &bar_segs) {
                                let mut c = v.config.clone();
                                features::set_phrase_bars(&mut c, bars);
                                ops.push(Op::Update(v.index, c));
                            }
                            ui.label(RichText::new("bars").size(11.0).color(pal::TEXT_DIM));
                        }
                    }
                }
                ops.len() > before
            });
            options_clicked = row.inner || row.response.hovered() || row.response.clicked();
        });
        // Only the empty pad area toggles on/off; mode / Test / bars keep the click.
        if bg_clicked && !options_clicked {
            if on {
                ops.push(Op::Feature(active, false));
            } else {
                ops.push(Op::PulseMode(active));
            }
        }
    }

    fn feature_tile(
        &self,
        ui: &mut Ui,
        state: &FeatureState<'_>,
        width: f32,
        lights_output: &Option<String>,
        ops: &mut Vec<Op>,
    ) {
        let f = state.feature;
        let on = state.on();
        let color = feature_color(f);
        let (rect, bg) = ui.allocate_exact_size(vec2(width, TILE_HEIGHT), Sense::click());
        let clicked = bg.clicked();
        paint_tile(ui, rect, color, on, state.lit(), bg.hovered());
        bg.on_hover_text(format!(
            "{}\n\nTap to turn {}.",
            f.blurb(),
            if on { "off" } else { "on" }
        ))
        .context_menu(|ui| {
            if on
                && state.parts.iter().any(|v| !v.config.event.is_state())
                && ui.button("Try it").clicked()
            {
                for v in &state.parts {
                    ops.push(Op::Try(v.index, true));
                }
                ui.close_menu();
            }
            if ui
                .button("Make an editable copy")
                    .on_hover_text("Copies it into Custom, where every part of it can be changed")
                    .clicked()
                {
                    ops.push(Op::CopyFeature(f));
                    ui.close_menu();
                }
        });
        let inner = rect.shrink2(vec2(14.0, 12.0));
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min))
                .id_salt(("feature", f.title())),
        );
        child.horizontal(|ui| {
            pad(ui, color, on, state.lit());
            ui.label(RichText::new(f.title()).size(14.5).strong().color(if on {
                pal::TEXT
            } else {
                pal::TEXT_DIM
            }));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(if on { "On" } else { "Off" })
                        .size(11.5)
                        .color(if on { color } else { pal::TEXT_FAINT.get() }),
                );
            });
        });
        child.add_space(2.0);
        child
            .add(egui::Label::new(RichText::new(f.blurb()).size(11.5).color(pal::TEXT_DIM)).wrap());
        let mut options_clicked = false;
        child.with_layout(Layout::bottom_up(Align::Min), |ui| {
            if let Some((text, color)) = on.then(|| state.problem(&self.midi_outputs)).flatten() {
                ui.add(
                    egui::Label::new(RichText::new(text.clone()).size(11.0).color(color))
                        .truncate(),
                )
                .on_hover_text(text);
            }
            if on {
                ui.horizontal(|ui| {
                    let before = ops.len();
                    feature_options(ui, state, lights_output, &self.midi_outputs, ops);
                    options_clicked = ops.len() > before;
                });
            }
        });
        // One tap on the pad flips it; option buttons and the context menu keep the click.
        if clicked && !options_clicked {
            ops.push(Op::Feature(f, !on));
        }
    }

    fn using_our_lights(&self, lights_output: &Option<String>) -> bool {
        lights_output.as_deref() == Some(VIRTUAL_OUTPUT_NAME) && self.app.outputs.midi.has_virtual()
    }

    fn lights_hint(&mut self, ui: &mut Ui, lights_output: &Option<String>, ops: &mut Vec<Op>) {
        if self.midi_outputs.is_empty() {
            no_midi_help(ui);
            return;
        }
        if self.using_our_lights(lights_output) && !self.triggers.lights_advanced {
            ui.horizontal_wrapped(|ui| {
                widgets::hint(ui, format!("Lights leave as “{VIRTUAL_OUTPUT_NAME}”. In your lighting app, pick that input, turn on MIDI Learn, then press Test on a pad."));
            });
        } else if self.triggers.lights_advanced {
            ui.horizontal_wrapped(|ui| {
                widgets::hint(ui, "In your lighting or visuals app, turn on MIDI Learn, pick what should react, then press Test on a pad.");
                if lights_output.as_deref() == Some(VIRTUAL_OUTPUT_NAME) && ui.small_button("Use Beat Link Trigger").clicked() {
                    ops.push(Op::LightsAdvanced(false));
                    ops.push(Op::LightsOutput(Some(VIRTUAL_OUTPUT_NAME.into())));
                }
            });
        } else {
            widgets::hint(ui, "In your lighting or visuals app, turn on MIDI Learn, pick what should react, then press Test on a pad.");
        }
    }

    /// Ableton Link has its own page; its pad says how it stands and goes there.
    fn link_tile(&self, ui: &mut Ui, width: f32, ops: &mut Vec<Op>) {
        let state = self.app.carabiner.state();
        let connected = state.connected;
        let (rect, bg) = ui.allocate_exact_size(vec2(width, TILE_HEIGHT), Sense::click());
        paint_tile(ui, rect, pal::SYNC, connected, false, bg.hovered());
        if bg.clicked() {
            ops.push(Op::Go(Page::Link));
        }
        let inner = rect.shrink2(vec2(14.0, 12.0));
        let mut ui = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::top_down(Align::Min))
                .id_salt("link-tile"),
        );
        ui.horizontal(|ui| {
            pad(ui, pal::SYNC, connected, false);
            ui.label(
                RichText::new("Ableton Link")
                    .size(14.5)
                    .strong()
                    .color(if connected { pal::TEXT } else { pal::TEXT_DIM }),
            );
        });
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                RichText::new("Live, DJ apps and controllers stay in time with MASTER.")
                    .size(11.5)
                    .color(pal::TEXT_DIM),
            )
            .wrap(),
        );
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            ui.horizontal(|ui| {
                let label = if connected {
                    format!("Connected · {:.1} BPM", state.link_bpm)
                } else {
                    "Not set up".into()
                };
                ui.label(RichText::new(label).size(11.5).color(if connected {
                    pal::OK.get()
                } else {
                    pal::TEXT_FAINT.get()
                }));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .button(if connected { "Open" } else { "Set Up…" })
                        .clicked()
                    {
                        ops.push(Op::Go(Page::Link));
                    }
                });
            });
        });
    }

    fn my_triggers(&mut self, ui: &mut Ui, views: &[TriggerView], ops: &mut Vec<Op>) {
        let own: Vec<&TriggerView> = views
            .iter()
            .filter(|v| !features::is_feature(&v.config))
            .collect();
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            widgets::caption(ui, "Custom");
            if !own.is_empty() {
                ui.label(
                    RichText::new(own.len().to_string())
                        .size(10.5)
                        .color(pal::TEXT_FAINT),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("+ Custom").clicked() {
                    ops.push(Op::New);
                }
            });
        });
        ui.add_space(4.0);
        if own.is_empty() {
            widgets::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Need something the pads don't do?").color(pal::TEXT));
                        widgets::hint(
                            ui,
                            "Build a custom rule — we'll ask what you want, then you fill in the sentence.",
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::primary_button(ui, "+ Custom").clicked() {
                            ops.push(Op::New);
                        }
                    });
                });
            });
            return;
        }
        widgets::card()
            .inner_margin(Margin::same(4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (row, v) in own.iter().enumerate() {
                    if row > 0 {
                        let y = ui.cursor().top();
                        let x = ui.max_rect().x_range();
                        ui.painter().hline(
                            x.min + 40.0..=x.max - 8.0,
                            y,
                            Stroke::new(1.0_f32, pal::SEPARATOR),
                        );
                    }
                    self.trigger_row(ui, v, ops);
                }
            });
    }

    fn trigger_row(&self, ui: &mut Ui, v: &TriggerView, ops: &mut Vec<Op>) {
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::click());
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(theme::R_MED), pal::ACCENT_SOFT);
        }
        let c = &v.config;
        let on = rules::is_on(c);
        widgets::paint_led(
            ui.painter(),
            pos2(rect.left() + 20.0, rect.center().y),
            5.0,
            pal::OK.get(),
            led_state(v),
        );
        let inner = Rect::from_min_max(
            pos2(rect.left() + 38.0, rect.top() + 8.0),
            pos2(rect.right() - 10.0, rect.bottom() - 6.0),
        );
        let mut ui = ui.new_child(
            UiBuilder::new()
                .max_rect(inner)
                .layout(Layout::right_to_left(Align::Center))
                .id_salt(("trigger-row", &c.uuid)),
        );
        ui.label(RichText::new("›").size(18.0).color(pal::TEXT_FAINT));
        let mut switched = on;
        if widgets::toggle(&mut ui, &mut switched).changed() {
            ops.push(Op::Switch(v.clone(), switched));
        }
        ui.add_space(8.0);
        let (state, state_color) = state_text(v);
        ui.label(RichText::new(state).size(11.5).color(state_color));
        ui.add_space(12.0);
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let named = !c.comment.trim().is_empty();
            let title = trigger_name(c);
            ui.add(
                egui::Label::new(RichText::new(title).size(13.5).color(if on {
                    pal::TEXT
                } else {
                    pal::TEXT_FAINT
                }))
                .truncate(),
            );
            let (line, color) = match problem(v, &self.midi_outputs) {
                Some(p) if on => p,
                _ if named => (
                    rules::sentence(c, !action_code(c).is_empty()),
                    pal::TEXT_DIM.get(),
                ),
                _ => (
                    rules::sentence(c, !action_code(c).is_empty())
                        .split_once(": ")
                        .map(|(_, rest)| capitalize(rest))
                        .unwrap_or_default(),
                    pal::TEXT_DIM.get(),
                ),
            };
            ui.add(egui::Label::new(RichText::new(line).size(11.5).color(color)).truncate());
        });
        if response.clicked() {
            ops.push(Op::Open(c.uuid.clone()));
        }
        response.context_menu(|ui| {
            trigger_menu(ui, v, ops);
        });
    }

    // ------------------------------------------------------------------ actions

    fn apply(&mut self, ops: Vec<Op>, views: &[TriggerView]) {
        for op in ops {
            match op {
                Op::Feature(f, on) => self.switch_feature(f, on, views),
                Op::PulseMode(mode) => self.set_pulse_mode(mode, views),
                Op::Update(i, c) => self.app.triggers.update(i, c),
                Op::TestLight(output, note) => self.test_light(output, note, 1),
                Op::CopyFeature(f) => self.copy_feature(f, views),
                Op::LightsOutput(output) => {
                    self.triggers.lights_output = output.clone();
                    for v in views.iter().filter(|v| {
                        Feature::of(&v.config)
                            .map(|(f, _)| f.section() == Section::Lights)
                            .unwrap_or(false)
                    }) {
                        let mut c = v.config.clone();
                        features::set_output(&mut c, output.clone());
                        self.app.triggers.update(v.index, c);
                    }
                }
                Op::Go(page) => self.page = page,
                Op::Open(uuid) => {
                    self.triggers.picking_new = false;
                    self.triggers.selected = Some(uuid);
                    self.triggers.show_code = false;
                }
                Op::New => self.triggers.add_new(&self.app),
                Op::Starter(starter) => {
                    let output = self
                        .triggers
                        .lights_output
                        .clone()
                        .or_else(|| features::suggested_output(&self.midi_outputs));
                    self.triggers.open_new(&self.app, starter.build(output));
                }
                Op::CancelNew => self.triggers.picking_new = false,
                Op::Switch(v, on) => self.set_trigger_on(&v, on),
                Op::Try(i, start) => self.app.triggers.simulate_message(i, start),
                Op::Duplicate(c) => self.duplicate_trigger(c),
                Op::Delete(v) => self.confirm_delete_trigger(&v),
                Op::RescanMidi => self.rescan_midi(),
                Op::LightsAdvanced(on) => self.triggers.lights_advanced = on,
            }
        }
    }

    fn rescan_midi(&mut self) {
        self.refresh_midi_outputs();
        let n = self.midi_outputs.len();
        if n == 0 {
            self.info("No MIDI connections found.");
        } else {
            self.info(format!(
                "Found {n} MIDI connection{}.",
                if n == 1 { "" } else { "s" }
            ));
        }
    }

    /// Switch a feature on (making its triggers the first time) or off (keeping
    /// them, switched off, so its options are remembered).
    fn switch_feature(&mut self, f: Feature, on: bool, views: &[TriggerView]) {
        if on && f.uses_midi() {
            let _ = self.app.outputs.midi.ensure_virtual();
            self.refresh_midi_outputs();
            if self.triggers.lights_output.is_none() {
                self.triggers.lights_output = features::suggested_output(&self.midi_outputs);
            }
        }
        let output = if f.uses_midi() {
            self.triggers
                .lights_output
                .clone()
                .or_else(|| features::suggested_output(&self.midi_outputs))
        } else {
            None
        };
        for config in f.build(output.clone()) {
            match views.iter().find(|v| v.config.uuid == config.uuid) {
                Some(v) => {
                    let mut c = v.config.clone();
                    c.enabled = if on {
                        EnabledMode::Always
                    } else {
                        EnabledMode::Never
                    };
                    if on && f.uses_midi() && features::output(&c).is_none() {
                        features::set_output(&mut c, output.clone());
                    }
                    self.app.triggers.update(v.index, c);
                }
                None if on => {
                    self.app.triggers.add(config);
                }
                None => {}
            }
        }
        if on && f.uses_midi() && output.is_none() {
            self.triggers.lights_advanced = true;
            self.err(format!(
                "{} needs a MIDI connection. Choose one next to Lights, or enable the IAC Driver.",
                f.title()
            ));
        }
    }

    /// Turn on one Beat Lights mode and ensure the other two are off.
    ///
    /// Re-reads live trigger views between steps so a newly added mode (or an
    /// older file with several modes armed) never leaves a second pulse on.
    fn set_pulse_mode(&mut self, mode: Feature, _views: &[TriggerView]) {
        debug_assert!(mode.is_pulse(), "{mode:?} is not a Beat Lights mode");
        for f in features::PULSE_FEATURES {
            if f != mode {
                let views = self.app.triggers.views();
                self.switch_feature(f, false, &views);
            }
        }
        let views = self.app.triggers.views();
        self.switch_feature(mode, true, &views);
    }

    fn copy_feature(&mut self, f: Feature, views: &[TriggerView]) {
        let existing: Vec<TriggerConfig> = f
            .uuids()
            .iter()
            .filter_map(|u| views.iter().find(|v| &v.config.uuid == u))
            .map(|v| v.config.clone())
            .collect();
        let configs = if existing.is_empty() {
            f.build(self.triggers.lights_output.clone())
        } else {
            existing
        };
        let mut first = None;
        for c in configs {
            let copy = TriggerConfig {
                comment: format!("{} (my copy)", c.comment),
                enabled: EnabledMode::Always,
                ..c.with_new_uuid()
            };
            first.get_or_insert(copy.uuid.clone());
            self.app.triggers.add(copy);
        }
        self.triggers.selected = first;
        self.info(format!(
            "Copied {} into Custom. Switch the pad off if the copy replaces it.",
            if f.is_pulse() { "Beat Lights" } else { f.title() }
        ));
    }

    /// Light a light for a moment, so lighting software can learn it.
    fn test_light(&mut self, output: Option<String>, note: u8, channel: u8) {
        let Some(o) = output.or_else(|| {
            let _ = self.app.outputs.midi.ensure_virtual();
            self.refresh_midi_outputs();
            features::suggested_output(&self.midi_outputs)
        }) else {
            self.err("Choose where your lights are connected first (next to Lights & Visuals).");
            return;
        };
        if let Err(e) = self.app.outputs.midi.note_on(&o, note, 127, channel) {
            self.err(format!("Couldn't send to {o}: {e}"));
            return;
        }
        let app = self.app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(TEST_LIGHT);
            if let Err(e) = app.outputs.midi.note_off(&o, note, channel) {
                log::warn!("Test light off: {e}");
            }
        });
    }

    fn confirm_delete_trigger(&mut self, v: &TriggerView) {
        self.dialogs.confirm(Confirm {
            title: format!("Delete “{}”?", trigger_name(&v.config)),
            body: "The trigger and everything it does will be removed.".into(),
            action_label: "Delete Trigger".into(),
            action: ConfirmAction::DeleteTrigger(v.config.uuid.clone()),
        });
    }

    pub(super) fn delete_trigger(&mut self, uuid: &str) {
        let views = self.app.triggers.views();
        if let Some(v) = views.iter().find(|v| v.config.uuid == uuid) {
            let name = trigger_name(&v.config);
            self.app.triggers.remove(v.index);
            if self.triggers.selected.as_deref() == Some(uuid) {
                self.triggers.selected = None;
            }
            self.info(format!("Deleted {name}."));
        }
    }

    fn set_trigger_on(&mut self, v: &TriggerView, on: bool) {
        let mut c = v.config.clone();
        c.enabled = if on {
            EnabledMode::Always
        } else {
            EnabledMode::Never
        };
        self.app.triggers.update(v.index, c);
    }

    fn duplicate_trigger(&mut self, c: TriggerConfig) {
        let copy = TriggerConfig {
            comment: if c.comment.is_empty() {
                String::new()
            } else {
                format!("{} copy", c.comment)
            },
            ..c.with_new_uuid()
        };
        self.triggers.open_new(&self.app, copy);
    }

    // ------------------------------------------------------------------ editor

    fn trigger_editor(&mut self, ui: &mut Ui, v: &TriggerView) {
        let mut c = v.config.clone();
        let mut edit = RuleEdit::default();
        let mut ops = Vec::new();
        let code = action_code(&c);
        let decks: Vec<u8> = {
            let mut d: Vec<u8> = DECKS.to_vec();
            d.extend(
                self.app
                    .devices()
                    .iter()
                    .map(|x| x.number)
                    .filter(|n| (5..=6).contains(n)),
            );
            if let crate::config::PlayerChoice::Player(n) = c.players {
                d.push(n);
            }
            d.sort_unstable();
            d.dedup();
            d
        };
        let surroundings = Surroundings {
            midi_outputs: self.midi_outputs.clone(),
            presets: self
                .app
                .settings
                .read()
                .player_presets
                .keys()
                .cloned()
                .collect(),
            link_connected: self.app.carabiner.is_connected(),
            errors: v.errors.clone(),
            decks,
        };

        // The bar across the top: back, name, state, switch, and the rest in a menu.
        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(RichText::new("‹ Triggers").size(14.0).color(pal::ACCENT))
                        .frame(false),
                )
                .on_hover_text("Back to all triggers (Esc)")
                .clicked()
            {
                self.triggers.selected = None;
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button(RichText::new("•••").color(pal::TEXT_DIM), |ui| {
                    trigger_menu(ui, v, &mut ops);
                    ui.separator();
                    let label = if self.triggers.show_code {
                        "Hide Custom Code"
                    } else {
                        "Custom Code…"
                    };
                    if ui
                        .button(label)
                        .on_hover_text("For anything the menus can't do")
                        .clicked()
                    {
                        self.triggers.show_code = !self.triggers.show_code;
                        ui.close_menu();
                    }
                });
                let mut on = rules::is_on(&c);
                if widgets::toggle(ui, &mut on)
                    .on_hover_text("Switch the trigger on or off")
                    .changed()
                {
                    c.enabled = if on {
                        EnabledMode::Always
                    } else {
                        EnabledMode::Never
                    };
                    edit.changed = true;
                }
                ui.add_space(6.0);
                let (text, color) = state_text(v);
                ui.label(RichText::new(text).color(color));
                widgets::led(ui, pal::OK.get(), led_state(v), 18.0);
                ui.add_space(10.0);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    edit.changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut c.comment)
                                .hint_text("Name this trigger")
                                .font(theme::display_font(19.0))
                                .frame(false)
                                .desired_width(ui.available_width()),
                        )
                        .changed();
                });
            });
        });
        if ui.input(|i| i.key_pressed(Key::Escape))
            && !ui
                .ctx()
                .memory(|m| m.focused().is_some() || m.any_popup_open())
        {
            self.triggers.selected = None;
        }
        Frame::new()
            .fill(pal::ACCENT_SOFT.get())
            .corner_radius(CornerRadius::same(theme::R_MED))
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width().min(860.0));
                ui.add(
                    egui::Label::new(
                        RichText::new(rules::sentence(&c, !code.is_empty()))
                            .size(14.0)
                            .color(pal::TEXT),
                    )
                    .wrap(),
                );
            });
        if let Some((text, color)) = problem(v, &self.midi_outputs) {
            ui.add_space(4.0);
            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).wrap());
        }
        ui.add_space(10.0);

        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let width = ui.available_width().min(860.0);
            ui.set_max_width(width);
            let code_kinds = code.clone();
            rule_editor::sentence_editor(ui, &mut c, &mut edit, &surroundings, &code_kinds);

            if self.triggers.show_code || has_code(&c) {
                ui.add_space(14.0);
                let errors = v.errors.len();
                let title = if errors > 0 { RichText::new(format!("Custom code  ⚠ {errors}")).color(pal::ERR) } else { RichText::new("Custom code").color(pal::TEXT_DIM) };
                egui::CollapsingHeader::new(title).id_salt(("code", &c.uuid)).default_open(self.triggers.show_code || errors > 0).show(ui, |ui| {
                    widgets::hint(ui, "Code that runs at each moment, for anything the menus can't do. Hover a name for details.");
                    ui.add_space(4.0);
                    for (kind, title, help) in TRIGGER_EXPRESSIONS {
                        if expression_row(ui, title, help, !c.expression(kind).trim().is_empty(), v.errors.get(*kind)) {
                            edit.open = Some(kind);
                        }
                    }
                    ui.add_space(4.0);
                    if ui.small_button("Shared code for all triggers…").clicked() {
                        edit.go_to = Some(Page::GlobalExpressions);
                    }
                });
            }
            ui.add_space(16.0);
        });

        if edit.changed {
            self.app.triggers.update(v.index, c.clone());
        }
        if let Some(kind) = edit.open {
            self.open_editor(ExprTarget::Trigger {
                uuid: c.uuid.clone(),
                kind: kind.to_string(),
            });
        }
        if edit.rescan_midi {
            self.rescan_midi();
        }
        if let Some((output, note, channel)) = edit.test_light {
            self.test_light(output, note, channel);
        }
        if let Some(page) = edit.go_to {
            self.page = page;
        }
        let views = self.app.triggers.views();
        self.apply(ops, &views);
    }

    // ------------------------------------------------------------------ globals

    pub(super) fn globals_page(&mut self, ui: &mut Ui) {
        widgets::page_title(ui, "Shared Code", "Code shared by every trigger, and code that runs as Beat Link Trigger starts, goes online or offline, and quits.");
        ui.add_space(12.0);
        let errors = self.app.triggers.global_errors.read().clone();
        let mut open = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(820.0);
                for (kind, title, help) in GLOBAL_EXPRESSIONS {
                    let code = self.app.settings.read().global_expression(kind).to_string();
                    widgets::card().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let color = if errors.contains_key(*kind) {
                                pal::ERR
                            } else if code.trim().is_empty() {
                                pal::LED_OFF
                            } else {
                                pal::ACCENT
                            };
                            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                            ui.painter().circle_filled(r.center(), 4.0, color);
                            ui.label(RichText::new(*title).size(15.0).color(pal::TEXT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let label = if code.trim().is_empty() {
                                    "Write…"
                                } else {
                                    "Edit"
                                };
                                if ui.button(label).clicked() {
                                    open = Some(kind);
                                }
                                if !code.trim().is_empty() {
                                    widgets::hint(
                                        ui,
                                        format!(
                                            "{} line{}",
                                            code.lines().count(),
                                            if code.lines().count() == 1 { "" } else { "s" }
                                        ),
                                    );
                                }
                            });
                        });
                        widgets::hint(ui, *help);
                        if let Some(err) = errors.get(*kind) {
                            ui.colored_label(pal::ERR, err);
                        }
                        if !code.trim().is_empty() {
                            let preview: String =
                                code.lines().take(3).collect::<Vec<_>>().join("\n");
                            ui.add_space(4.0);
                            Frame::new()
                                .fill(pal::BG_FIELD.get())
                                .corner_radius(CornerRadius::same(theme::R_SMALL))
                                .inner_margin(Margin::same(8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(preview).monospace().color(pal::TEXT_DIM),
                                    );
                                });
                        }
                    });
                    ui.add_space(8.0);
                }
            });
        if let Some(kind) = open {
            self.open_editor(ExprTarget::Global(kind.to_string()));
        }
    }
}

const LIGHTS_HELP: &str = "Your lighting or visuals software listens on a MIDI connection. Beat Link Trigger offers its own; otherwise use the IAC Driver (Mac) or loopMIDI (Windows).";

/// What to do when there are no MIDI connections at all.
fn no_midi_help(ui: &mut Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("No MIDI connections yet.").size(11.5).color(pal::WARN));
        #[cfg(target_os = "macos")]
        {
            widgets::hint(ui, "On a Mac, switch on the IAC Driver in Audio MIDI Setup (Window › Show MIDI Studio), then press ⟳.");
            if ui.small_button("Open Audio MIDI Setup").clicked() {
                if let Err(e) = std::process::Command::new("open").args(["-a", "Audio MIDI Setup"]).spawn() {
                    log::warn!("Couldn't open Audio MIDI Setup: {e}");
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            widgets::hint(ui, "Create a loopMIDI or similar virtual port, then press ⟳ next to Lights & Visuals.");
        }
    });
}

/// The menu of things to do with one of the user's triggers.
fn trigger_menu(ui: &mut Ui, v: &TriggerView, ops: &mut Vec<Op>) {
    if v.config.event.is_state() {
        if ui
            .button("Try It: Start")
            .on_hover_text("Do what it does as it starts, without waiting for a deck")
            .clicked()
        {
            ops.push(Op::Try(v.index, true));
            ui.close_menu();
        }
        if ui
            .button("Try It: Stop")
            .on_hover_text("Do what it does as it stops")
            .clicked()
        {
            ops.push(Op::Try(v.index, false));
            ui.close_menu();
        }
    } else if ui
        .button("Try It")
        .on_hover_text("Do what it does now, without waiting for a deck")
        .clicked()
    {
        ops.push(Op::Try(v.index, true));
        ui.close_menu();
    }
    ui.separator();
    if ui.button("Duplicate").clicked() {
        ops.push(Op::Duplicate(v.config.clone()));
        ui.close_menu();
    }
    if ui
        .button(RichText::new("Delete…").color(pal::ERR))
        .clicked()
    {
        ops.push(Op::Delete(v.clone()));
        ui.close_menu();
    }
}

/// The few options a feature has, on its pad.
fn feature_options(
    ui: &mut Ui,
    state: &FeatureState<'_>,
    lights_output: &Option<String>,
    outputs: &[String],
    ops: &mut Vec<Op>,
) {
    let f = state.feature;
    match f {
        Feature::PlayNext => {
            let Some(v) = state.first() else { return };
            let (mut from, mut to) = features::play_next(&v.config);
            ui.label(RichText::new("When").color(pal::TEXT_DIM));
            let a = deck_picker(ui, "play-next-from", &mut from);
            ui.label(RichText::new("stops, play").color(pal::TEXT_DIM));
            let b = deck_picker(ui, "play-next-to", &mut to);
            if (a || b) && from != to {
                let mut c = v.config.clone();
                features::set_play_next(&mut c, from, to);
                ops.push(Op::Update(v.index, c));
            }
        }
        Feature::BeatFlash | Feature::BarFlash | Feature::PhraseFlash => {
            // Options live on the combined Beat Lights pad.
        }
        Feature::OnAirLights => {
            ui.label(RichText::new("Test").color(pal::TEXT_DIM));
            for d in DECKS {
                let deck =
                    egui::Button::new(RichText::new(d.to_string()).color(theme::deck_color(d)))
                        .min_size(vec2(24.0, 20.0));
                if ui
                    .add(deck)
                    .on_hover_text(format!("Light Deck {d}'s light now, for MIDI Learn"))
                    .clicked()
                {
                    ops.push(Op::TestLight(
                        lights_output.clone(),
                        f.note(Some(d)).unwrap_or_default(),
                    ));
                }
            }
        }
        Feature::MidiClock => {
            let Some(v) = state.first() else { return };
            let mut output = features::output(&v.config);
            if output_picker(ui, "clock-output", &mut output, outputs, 140.0) {
                let mut c = v.config.clone();
                features::set_output(&mut c, output);
                ops.push(Op::Update(v.index, c));
            }
            let mut transport = features::clock_transport(&v.config);
            if ui
                .checkbox(&mut transport, "Start/Stop")
                .on_hover_text(
                    "Also start the gear when the music starts, and stop it when it stops",
                )
                .changed()
            {
                let mut c = v.config.clone();
                features::set_clock_transport(&mut c, transport);
                ops.push(Op::Update(v.index, c));
            }
        }
        Feature::AutoRecord => {
            if ui.button("Recorder Settings…").clicked() {
                ops.push(Op::Go(Page::Recorder));
            }
        }
        Feature::AutoMaster | Feature::AutoSync | Feature::AutoOnAir => {
            let decks: Vec<u8> = state
                .parts
                .iter()
                .flat_map(|v| v.active_decks.iter().copied())
                .collect();
            let text = if decks.is_empty() {
                "Waiting for play".to_string()
            } else {
                format!("On {}", deck_list(&decks))
            };
            ui.label(RichText::new(text).size(11.5).color(pal::TEXT_FAINT));
        }
    }
}

/// A small deck number picker in the deck colors.
fn deck_picker(ui: &mut Ui, id: &str, deck: &mut u8) -> bool {
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .width(64.0)
        .selected_text(RichText::new(format!("Deck {deck}")).color(theme::deck_color(*deck)))
        .show_ui(ui, |ui| {
            for d in DECKS {
                changed |= ui
                    .selectable_value(
                        deck,
                        d,
                        RichText::new(format!("Deck {d}")).color(theme::deck_color(d)),
                    )
                    .changed();
            }
        });
    changed
}

fn output_label(name: &str) -> String {
    if name == VIRTUAL_OUTPUT_NAME {
        format!("{name} (this app)")
    } else {
        name.to_string()
    }
}

/// A MIDI connection picker. Returns true when the choice changed.
pub(super) fn output_picker(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    output: &mut Option<String>,
    outputs: &[String],
    width: f32,
) -> bool {
    let missing = output
        .as_ref()
        .map(|o| !outputs.contains(o))
        .unwrap_or(false);
    let text = match output.as_deref() {
        Some(o) if missing => RichText::new(format!("{o} (not connected)")).color(pal::ERR),
        Some(o) => RichText::new(output_label(o)),
        None => RichText::new("Choose…").color(pal::WARN),
    };
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .width(width)
        .selected_text(text)
        .show_ui(ui, |ui| {
            for name in outputs {
                changed |= ui
                    .selectable_value(output, Some(name.clone()), output_label(name))
                    .changed();
            }
            if outputs.is_empty() {
                ui.label(RichText::new("No MIDI connections found").color(pal::TEXT_FAINT));
            }
        });
    changed
}

/// A feature's pad: a raised tile that takes on its color when switched on, and
/// lights up as it fires.
fn paint_tile(ui: &Ui, rect: Rect, color: Color32, on: bool, lit: bool, hovered: bool) {
    let p = ui.painter();
    let fill = if hovered {
        pal::BG_CONTROL.get()
    } else {
        pal::BG_CARD.get()
    };
    p.rect_filled(rect, CornerRadius::same(theme::R_LARGE), fill);
    if lit {
        p.rect_filled(
            rect,
            CornerRadius::same(theme::R_LARGE),
            color.gamma_multiply(0.16),
        );
    }
    let edge = if on {
        color.gamma_multiply(if lit { 0.95 } else { 0.55 })
    } else {
        pal::SEPARATOR_STRONG.get()
    };
    p.rect_stroke(
        rect,
        CornerRadius::same(theme::R_LARGE),
        Stroke::new(if on { 1.5_f32 } else { 1.0_f32 }, edge),
        egui::StrokeKind::Inside,
    );
}

/// The small square pad beside a feature's name, lit in its color when on.
fn pad(ui: &mut Ui, color: Color32, on: bool, lit: bool) {
    let (r, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
    let r = r.shrink(1.0);
    let p = ui.painter();
    if on {
        p.rect_filled(
            r,
            CornerRadius::same(3),
            if lit {
                color
            } else {
                color.gamma_multiply(0.7)
            },
        );
        if lit {
            p.rect_stroke(
                r.expand(2.0),
                CornerRadius::same(4),
                Stroke::new(1.5_f32, color.gamma_multiply(0.5)),
                egui::StrokeKind::Outside,
            );
        }
    } else {
        p.rect_filled(r, CornerRadius::same(3), pal::LED_OFF.get());
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Section heading inside an inspector.
pub(super) fn section(ui: &mut Ui, title: &str, help: &str) {
    ui.add_space(14.0);
    widgets::caption(ui, title);
    if !help.is_empty() {
        widgets::hint(ui, help);
    }
    ui.add_space(4.0);
}

/// One expression in the custom code list. Returns true if its button was clicked.
pub(super) fn expression_row(
    ui: &mut Ui,
    title: &str,
    help: &str,
    set: bool,
    error: Option<&String>,
) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        let color = if error.is_some() {
            pal::ERR
        } else if set {
            pal::ACCENT
        } else {
            pal::LED_OFF
        };
        let (r, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 3.5, color);
        let name = title.trim_end_matches(" Expression");
        let label =
            ui.label(RichText::new(name).color(if set { pal::TEXT } else { pal::TEXT_DIM }));
        if !help.is_empty() {
            label.on_hover_text(help);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.small_button(if set { "Edit" } else { "Add" }).clicked() {
                clicked = true;
            }
        });
    });
    if let Some(e) = error {
        ui.add(egui::Label::new(RichText::new(e).size(11.5).color(pal::ERR)).wrap());
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{MessageKind, PlayerChoice};
    use crate::rules::{Condition, TriggerEvent};
    use std::collections::BTreeMap;
    use std::time::Instant;

    fn view(config: TriggerConfig) -> TriggerView {
        TriggerView {
            index: 0,
            config,
            playing: false,
            on_air: false,
            enabled: true,
            tripped: false,
            tracking: None,
            status_summary: None,
            errors: BTreeMap::new(),
            blocked_by: None,
            last_fired: None,
            fire_count: 0,
            last_error: None,
            active_decks: Vec::new(),
        }
    }

    fn rule(players: PlayerChoice, event: TriggerEvent) -> TriggerConfig {
        TriggerConfig {
            players,
            event,
            enabled: EnabledMode::Always,
            message: MessageKind::Custom,
            ..TriggerConfig::default()
        }
    }

    #[test]
    fn state_text_says_what_is_happening() {
        let mut v = view(rule(PlayerChoice::Player(2), TriggerEvent::Playing));
        assert_eq!(state_text(&v).0, "Armed");
        v.blocked_by = Some(Condition::OnAir { is: true }.describe());
        assert_eq!(state_text(&v).0, "Waiting until it's ON AIR");
        v.tripped = true;
        v.tracking = Some(2);
        assert_eq!(state_text(&v).0, "Active on Deck 2");
        v.config.enabled = EnabledMode::Never;
        assert_eq!(state_text(&v).0, "Off");
        assert_eq!(led_state(&v), Led::Off);
    }

    #[test]
    fn state_text_for_each_deck_and_moments() {
        let mut v = view(rule(PlayerChoice::Each, TriggerEvent::Playing));
        v.active_decks = vec![1, 3];
        assert_eq!(state_text(&v).0, "Active on Decks 1, 3");
        let mut v = view(rule(PlayerChoice::Master, TriggerEvent::Beat));
        v.fire_count = 12;
        v.last_fired = Some((Instant::now() - Duration::from_secs(5), Some(1)));
        assert_eq!(state_text(&v).0, "Fired 12 times, last on Deck 1");
        assert_eq!(led_state(&v), Led::Armed);
        v.last_fired = Some((Instant::now(), Some(1)));
        assert_eq!(led_state(&v), Led::Lit, "flashes as it fires");
    }

    #[test]
    fn problems_come_first_and_name_the_fix() {
        let mut c = rule(PlayerChoice::Any, TriggerEvent::Playing);
        c.actions = vec![rules::Action::MidiNote {
            output: Some("IAC".into()),
            note: 60,
            velocity: 127,
            channel: 1,
        }];
        assert_eq!(problem(&view(c.clone()), &["IAC".into()]), None);
        assert_eq!(
            problem(&view(c.clone()), &[]).map(|p| p.1),
            Some(pal::ERR.get())
        );
        c.actions = vec![rules::Action::MidiNote {
            output: None,
            note: 60,
            velocity: 127,
            channel: 1,
        }];
        let (text, color) = problem(&view(c), &[]).unwrap();
        assert_eq!(color, pal::WARN.get());
        assert!(text.contains("MIDI connection"), "{text}");
    }

    #[test]
    fn unnamed_triggers_go_by_what_they_wait_for() {
        let c = rule(PlayerChoice::Player(3), TriggerEvent::TrackLoaded);
        assert_eq!(trigger_name(&c), "Deck 3 loads a track");
        assert_eq!(
            trigger_name(&TriggerConfig {
                comment: "Smoke".into(),
                ..c
            }),
            "Smoke"
        );
    }

    #[test]
    fn every_feature_has_a_pad_color() {
        for f in Feature::ALL {
            assert_ne!(feature_color(f), Color32::TRANSPARENT);
        }
    }
}
