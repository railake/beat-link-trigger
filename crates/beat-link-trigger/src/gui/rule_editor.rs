//! The trigger editor as a sentence you fill in: **When** a deck does something
//! (and optionally only if…), **then** these things happen. Everything is picked
//! from menus in the words the players and rekordbox use; MIDI details stay
//! folded away until wanted.

use super::theme::{self, pal};
use super::triggers::output_picker;
use super::widgets::{self, Segment};
use super::Page;
use crate::config::{PlayerChoice, TriggerConfig};
use crate::rules::{
    self, Action, ActionGroup, Condition, DeckCommand, DeckTarget, Phase, TrackField, TriggerEvent,
    PLACEHOLDERS,
};
use eframe::egui::{
    self, vec2, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke, Ui,
};
use std::collections::BTreeMap;

/// What an edit asks of the page, besides changing the trigger.
#[derive(Default)]
pub(super) struct RuleEdit {
    pub changed: bool,
    /// Open the code editor on this expression kind.
    pub open: Option<&'static str>,
    pub rescan_midi: bool,
    pub go_to: Option<Page>,
    /// Light a light for a moment: connection, note, channel.
    pub test_light: Option<(Option<String>, u8, u8)>,
}

/// What the editor needs to know about the world.
pub(super) struct Surroundings {
    pub midi_outputs: Vec<String>,
    pub presets: Vec<String>,
    pub link_connected: bool,
    /// Compile problems by expression kind.
    pub errors: BTreeMap<String, String>,
    /// The deck numbers to offer.
    pub decks: Vec<u8>,
}

/// The note name of a MIDI note number, in the C3 = 60 convention most DJ and
/// lighting software uses.
pub(super) fn note_name(n: u8) -> String {
    const NAMES: [&str; 12] = [
        "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
    ];
    format!("{}{}", NAMES[usize::from(n % 12)], i32::from(n / 12) - 2)
}

/// The events in the order the picker offers them: things a deck does, then the beat.
const EVENTS: [TriggerEvent; 7] = [
    TriggerEvent::Playing,
    TriggerEvent::OnAir,
    TriggerEvent::TempoMaster,
    TriggerEvent::TrackLoaded,
    TriggerEvent::Beat,
    TriggerEvent::Downbeat,
    TriggerEvent::EveryBars(16),
];

const PHRASES: [u8; 5] = [4, 8, 16, 32, 64];

/// The whole editor as one sentence: When … then ….
pub(super) fn sentence_editor(
    ui: &mut Ui,
    c: &mut TriggerConfig,
    edit: &mut RuleEdit,
    s: &Surroundings,
    code_kinds: &[&'static str],
) {
    Frame::new()
        .fill(pal::BG_CARD.get())
        .corner_radius(CornerRadius::same(theme::R_LARGE))
        .inner_margin(Margin::same(18))
        .stroke(Stroke::new(1.0_f32, pal::SEPARATOR_STRONG))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            when_sentence(ui, c, edit, s);
            ui.add_space(14.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().hline(
                r.x_range(),
                r.center().y,
                Stroke::new(1.0_f32, pal::SEPARATOR),
            );
            ui.add_space(14.0);
            then_sentence(ui, c, edit, s, code_kinds);
        });
    if edit.changed {
        refresh_any(c);
    }
}

/// "When [deck] [does this][, only if …]"
fn when_sentence(ui: &mut Ui, c: &mut TriggerConfig, edit: &mut RuleEdit, s: &Surroundings) {
    let uuid = c.uuid.clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 8.0);
        ui.label(
            RichText::new("When")
                .size(18.0)
                .strong()
                .color(pal::ACCENT.get()),
        );
        for d in &s.decks {
            if choice_button(
                ui,
                &d.to_string(),
                theme::deck_color(*d),
                c.players == PlayerChoice::Player(*d),
                36.0,
            )
            .on_hover_text(format!("Deck {d}"))
            .clicked()
            {
                c.players = PlayerChoice::Player(*d);
                edit.changed = true;
            }
        }
        if choice_button(
            ui,
            "MASTER",
            pal::MASTER,
            c.players == PlayerChoice::Master,
            0.0,
        )
        .on_hover_text("Whichever deck is MASTER")
        .clicked()
        {
            c.players = PlayerChoice::Master;
            edit.changed = true;
        }
        if choice_button(ui, "Any", pal::ACCENT.get(), is_any(c.players), 0.0)
            .on_hover_text("Any deck")
            .clicked()
            && !is_any(c.players)
        {
            c.players = PlayerChoice::Any;
            refresh_any(c);
            edit.changed = true;
        }
        let before = c.event;
        egui::ComboBox::from_id_salt(("event", &uuid))
            .width(210.0)
            .selected_text(RichText::new(c.event.label()).size(14.0))
            .show_ui(ui, |ui| {
                widgets::caption(ui, "Player");
                for e in &EVENTS[..4] {
                    event_choice(ui, &mut c.event, *e);
                }
                ui.add_space(4.0);
                widgets::caption(ui, "Beat");
                for e in &EVENTS[4..] {
                    event_choice(ui, &mut c.event, *e);
                }
            });
        if let TriggerEvent::EveryBars(n) = c.event {
            let mut bars = n;
            let labels: Vec<String> = PHRASES.iter().map(|l| l.to_string()).collect();
            let segments: Vec<Segment<'_, u8>> = PHRASES
                .iter()
                .zip(labels.iter())
                .map(|(l, t)| Segment::new(*l, t.as_str()))
                .collect();
            if widgets::segmented(ui, ("phrase", &uuid), &mut bars, &segments) {
                c.event = TriggerEvent::EveryBars(bars);
            }
            dim(ui, "bars");
        }
        if c.event != before {
            refresh_any(c);
            edit.changed = true;
        }
    });
    widgets::hint(ui, format!("{} {}", deck_help(c.players), c.event.help()));
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Only if").strong().color(pal::TEXT));
        widgets::hint(
            ui,
            if c.conditions.is_empty() {
                "optional — add a limit"
            } else if c.conditions.len() > 1 {
                "all of these are true"
            } else {
                "this is also true"
            },
        );
    });
    ui.add_space(2.0);
    conditions(ui, c, edit, s);
}

/// "…then [actions]"
fn then_sentence(
    ui: &mut Ui,
    c: &mut TriggerConfig,
    edit: &mut RuleEdit,
    s: &Surroundings,
    code_kinds: &[&'static str],
) {
    let uuid = c.uuid.clone();
    let event = c.event;
    let target_name = match c.players {
        PlayerChoice::Player(n) => format!("Deck {n}"),
        PlayerChoice::Master => "The master deck".into(),
        PlayerChoice::Any | PlayerChoice::Each => "That deck".into(),
    };
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("…then")
                .size(18.0)
                .strong()
                .color(pal::OK.get()),
        );
        if c.actions.is_empty() && code_kinds.is_empty() {
            widgets::hint(ui, "nothing yet — add what should happen");
        }
    });
    ui.add_space(6.0);
    if c.actions.is_empty() && code_kinds.is_empty() {
        widgets::hint(
            ui,
            "A deck to play, a light to flash, a recording to start…",
        );
        ui.add_space(4.0);
    }
    let mut remove = None;
    for (i, a) in c.actions.iter_mut().enumerate() {
        row_frame(ui, |ui| {
            action_editor(
                ui,
                (&uuid, i),
                a,
                event,
                &target_name,
                edit,
                s,
                &mut remove,
                i,
            )
        });
    }
    if let Some(i) = remove {
        c.actions.remove(i);
        edit.changed = true;
    }
    if !code_kinds.is_empty() {
        row_frame(ui, |ui| {
            ui.horizontal(|ui| {
                action_dot(ui, pal::SYNC);
                ui.label(RichText::new("Your code").strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Edit").clicked() {
                        edit.open = code_kinds.first().copied();
                    }
                });
            });
        });
    }
    let default_output = c
        .actions
        .iter()
        .find_map(|a| a.midi_output().cloned().flatten())
        .or_else(|| crate::features::suggested_output(&s.midi_outputs));
    ui.menu_button(RichText::new("+ What should happen?").color(pal::ACCENT), |ui| {
        ui.set_min_width(230.0);
        let mut group = None;
        for (g, label, action) in Action::menu(default_output, event.is_state()) {
            if group != Some(g) {
                if group.is_some() {
                    ui.add_space(4.0);
                }
                widgets::caption(ui, g.label());
                group = Some(g);
            }
            let needs_lasting = action.is_continuous() && !event.is_state();
            let response = ui.add_enabled(!needs_lasting, egui::Button::new(label));
            let response = if needs_lasting {
                response.on_disabled_hover_text(
                    "Keeps going while something lasts: choose Plays, Goes ON AIR or Takes MASTER.",
                )
            } else {
                response
            };
            if response.clicked() {
                c.actions.push(action);
                edit.changed = true;
                ui.close_menu();
            }
        }
    });
}

fn dim(ui: &mut Ui, text: impl Into<String>) -> egui::Response {
    ui.label(RichText::new(text.into()).color(pal::TEXT_DIM))
}

/// A big deck choice button, filled in `color` when chosen.
fn choice_button(
    ui: &mut Ui,
    label: &str,
    color: Color32,
    selected: bool,
    width: f32,
) -> egui::Response {
    let fg = if selected {
        if widgets::is_light(color) {
            Color32::BLACK
        } else {
            Color32::WHITE
        }
    } else {
        color
    };
    let fill = if selected {
        color
    } else {
        pal::BG_CONTROL.get()
    };
    ui.add(
        egui::Button::new(RichText::new(label).size(14.0).strong().color(fg))
            .fill(fill)
            .corner_radius(CornerRadius::same(theme::R_MED))
            .min_size(vec2(width, 32.0)),
    )
}

fn is_any(p: PlayerChoice) -> bool {
    matches!(p, PlayerChoice::Any | PlayerChoice::Each)
}

/// After the event or actions change, keep "any deck" meaning what it should.
fn refresh_any(c: &mut TriggerConfig) {
    let code = c.expressions.values().any(|s| !s.trim().is_empty());
    if is_any(c.players) && !code {
        c.players = rules::any_deck(c.event, &c.actions);
    }
}

// ------------------------------------------------------------------------- When

fn event_choice(ui: &mut Ui, current: &mut TriggerEvent, choice: TriggerEvent) {
    let selected = current.same_kind(choice);
    let label = match choice {
        TriggerEvent::EveryBars(_) => "Every few bars".to_string(),
        other => other.label(),
    };
    if ui
        .selectable_label(selected, label)
        .on_hover_text(choice.help())
        .clicked()
        && !selected
    {
        *current = choice;
    }
}

fn deck_help(p: PlayerChoice) -> String {
    match p {
        PlayerChoice::Any | PlayerChoice::Each => "Any deck.".into(),
        PlayerChoice::Master => "Whichever deck is MASTER.".into(),
        PlayerChoice::Player(n) => format!("Only Deck {n}."),
    }
}

fn conditions(ui: &mut Ui, c: &mut TriggerConfig, edit: &mut RuleEdit, s: &Surroundings) {
    let uuid = c.uuid.clone();
    let has_code = !c.expression("enabled").trim().is_empty();
    let mut remove = None;
    for (i, cond) in c.conditions.iter_mut().enumerate() {
        row_frame(ui, |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if remove_button(ui, "Remove this condition") {
                        remove = Some(i);
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            condition_editor(
                                ui,
                                (&uuid, i),
                                cond,
                                edit,
                                has_code,
                                s.errors.get("enabled"),
                            )
                        });
                    });
                });
            });
        });
    }
    if let Some(i) = remove {
        c.conditions.remove(i);
        edit.changed = true;
    }
    ui.add_space(2.0);
    ui.menu_button(RichText::new("+ Only if…").color(pal::ACCENT), |ui| {
        ui.set_min_width(200.0);
        for (label, cond) in Condition::menu() {
            if ui.button(label).clicked() {
                c.conditions.push(cond);
                edit.changed = true;
                ui.close_menu();
            }
        }
        if !c.conditions.contains(&Condition::Code) && has_code {
            ui.separator();
            if ui.button("My code says so").clicked() {
                c.conditions.push(Condition::Code);
                edit.changed = true;
                ui.close_menu();
            }
        }
    });
}

fn condition_editor(
    ui: &mut Ui,
    id: (&String, usize),
    cond: &mut Condition,
    edit: &mut RuleEdit,
    has_code: bool,
    error: Option<&String>,
) {
    let either = |ui: &mut Ui, is: &mut bool, edit: &mut RuleEdit, make: fn(bool) -> Condition| {
        egui::ComboBox::from_id_salt(("cond", id))
            .width(170.0)
            .selected_text(make(*is).describe())
            .show_ui(ui, |ui| {
                for choice in [true, false] {
                    edit.changed |= ui
                        .selectable_value(is, choice, make(choice).describe())
                        .changed();
                }
            });
    };
    match cond {
        Condition::OnAir { is } => either(ui, is, edit, |is| Condition::OnAir { is }),
        Condition::TempoMaster { is } => either(ui, is, edit, |is| Condition::TempoMaster { is }),
        Condition::Synced { is } => either(ui, is, edit, |is| Condition::Synced { is }),
        Condition::Playing { is } => either(ui, is, edit, |is| Condition::Playing { is }),
        Condition::Tempo { min, max } => {
            dim(ui, "the tempo is");
            edit.changed |= ui
                .add(
                    egui::DragValue::new(min)
                        .range(0.0..=300.0)
                        .speed(0.1)
                        .max_decimals(1),
                )
                .changed();
            dim(ui, "to");
            edit.changed |= ui
                .add(
                    egui::DragValue::new(max)
                        .range(0.0..=300.0)
                        .speed(0.1)
                        .max_decimals(1),
                )
                .changed();
            dim(ui, "BPM");
            if *max < *min {
                *max = *min;
            }
        }
        Condition::Track {
            field,
            text,
            negate,
        } => {
            dim(ui, "the");
            egui::ComboBox::from_id_salt(("track-field", id))
                .width(76.0)
                .selected_text(field.label().to_lowercase())
                .show_ui(ui, |ui| {
                    for f in TrackField::ALL {
                        edit.changed |= ui
                            .selectable_value(field, f, f.label().to_lowercase())
                            .changed();
                    }
                });
            let mut has = !*negate;
            if widgets::segmented(
                ui,
                ("has", id),
                &mut has,
                &[
                    Segment::new(true, "has"),
                    Segment::new(false, "doesn't have"),
                ],
            ) {
                *negate = !has;
                edit.changed = true;
            }
            edit.changed |= ui
                .add(
                    egui::TextEdit::singleline(text)
                        .hint_text("words")
                        .desired_width(120.0),
                )
                .changed();
        }
        Condition::Code => {
            ui.label("your code says so");
            if ui
                .small_button(if has_code { "Edit code" } else { "Write code" })
                .clicked()
            {
                edit.open = Some("enabled");
            }
            if !has_code {
                ui.colored_label(pal::WARN, "No code yet, so this never passes.");
            } else if let Some(e) = error {
                ui.colored_label(pal::ERR, e);
            }
        }
    }
}

// ------------------------------------------------------------------------- Then

fn row_frame(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(pal::BG_ROW_ALT.get())
        .corner_radius(CornerRadius::same(theme::R_MED))
        .inner_margin(Margin::same(10))
        .stroke(Stroke::new(1.0_f32, pal::SEPARATOR))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
    ui.add_space(6.0);
}

fn remove_button(ui: &mut Ui, tooltip: &str) -> bool {
    super::icons::button(ui, super::icons::Icon::Close, tooltip).clicked()
}

fn action_dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.0, color);
}

fn group_color(g: ActionGroup) -> Color32 {
    match g {
        ActionGroup::Decks => pal::MASTER,
        ActionGroup::Midi => pal::TILE_PINK,
        ActionGroup::Link => pal::SYNC,
        ActionGroup::Set => pal::ON_AIR,
        ActionGroup::Network => pal::TEXT_DIM.get(),
    }
}

/// The heading of an action's row.
fn action_heading(a: &Action, lasting: bool) -> String {
    match a {
        Action::MidiNote { .. } if lasting => "Hold a light on".into(),
        Action::MidiNote { .. } => "Flash a light".into(),
        Action::MidiCc { .. } => "Send a knob / fader".into(),
        Action::MidiProgram { .. } => "Change pattern".into(),
        Action::MidiClock { .. } => "Send clock".into(),
        Action::LinkSync { .. } => "Follow with Link".into(),
        Action::Osc { .. } => "Message another app".into(),
        Action::Deck { .. } => "Player".into(),
        Action::Recording { start: true, .. } => "Start recording".into(),
        Action::Recording { start: false, .. } => "Stop recording".into(),
    }
}

#[allow(clippy::too_many_arguments)]
fn action_editor(
    ui: &mut Ui,
    id: (&String, usize),
    a: &mut Action,
    event: TriggerEvent,
    target_name: &str,
    edit: &mut RuleEdit,
    s: &Surroundings,
    remove: &mut Option<usize>,
    i: usize,
) {
    let lasting = event.is_state();
    ui.horizontal(|ui| {
        action_dot(ui, group_color(a.group()));
        ui.label(
            RichText::new(action_heading(a, lasting))
                .strong()
                .color(pal::TEXT),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if remove_button(ui, "Remove") {
                *remove = Some(i);
            }
        });
    });
    ui.add_space(2.0);
    match a {
        Action::Deck { command, deck, .. } => {
            ui.horizontal_wrapped(|ui| {
                egui::ComboBox::from_id_salt(("deck-command", id))
                    .width(150.0)
                    .selected_text(command.label())
                    .show_ui(ui, |ui| {
                        for choice in DeckCommand::choices() {
                            let selected = command.same_kind(&choice);
                            if ui
                                .selectable_label(selected, choice.label())
                                .on_hover_text(choice.help())
                                .clicked()
                                && !selected
                            {
                                *command = choice;
                                edit.changed = true;
                            }
                        }
                    });
                let current = match deck {
                    DeckTarget::Same => RichText::new(target_name),
                    DeckTarget::Player(n) => {
                        RichText::new(format!("Deck {n}")).color(theme::deck_color(*n))
                    }
                };
                egui::ComboBox::from_id_salt(("deck-target", id))
                    .width(120.0)
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        edit.changed |= ui
                            .selectable_value(deck, DeckTarget::Same, target_name)
                            .on_hover_text("The deck that set it off")
                            .changed();
                        for n in &s.decks {
                            edit.changed |= ui
                                .selectable_value(
                                    deck,
                                    DeckTarget::Player(*n),
                                    RichText::new(format!("Deck {n}")).color(theme::deck_color(*n)),
                                )
                                .changed();
                        }
                    });
                if let DeckCommand::LoadSettings(preset) = command {
                    if s.presets.is_empty() {
                        if ui
                            .small_button("Make a preset…")
                            .on_hover_text("Save player settings as a preset in Player Remote")
                            .clicked()
                        {
                            edit.go_to = Some(Page::Remote);
                        }
                    } else {
                        let text = if preset.is_empty() {
                            RichText::new("Choose a preset…").color(pal::WARN)
                        } else {
                            RichText::new(preset.as_str())
                        };
                        egui::ComboBox::from_id_salt(("deck-preset", id))
                            .width(150.0)
                            .selected_text(text)
                            .show_ui(ui, |ui| {
                                for name in &s.presets {
                                    edit.changed |=
                                        ui.selectable_value(preset, name.clone(), name).changed();
                                }
                            });
                    }
                }
            });
            widgets::hint(ui, command.help());
        }
        Action::MidiNote {
            output,
            note,
            velocity,
            channel,
        } => {
            ui.horizontal_wrapped(|ui| {
                send_to(ui, id, output, s, edit);
                if ui
                    .button("Test")
                    .on_hover_text("Light it for a moment, for MIDI Learn")
                    .clicked()
                {
                    edit.test_light = Some((output.clone(), *note, *channel));
                }
            });
            egui::CollapsingHeader::new(
                RichText::new(format!("Note {} · channel {channel}", note_name(*note)))
                    .size(11.5)
                    .color(pal::TEXT_FAINT),
            )
            .id_salt(("note-details", id))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    dim(ui, "Note");
                    edit.changed |=
                        ui.add(egui::DragValue::new(note).range(0..=127).custom_formatter(
                            |n, _| format!("{} ({})", note_name(n as u8), n as u8),
                        ))
                        .changed();
                    dim(ui, "Channel");
                    edit.changed |= ui
                        .add(egui::DragValue::new(channel).range(1..=16))
                        .changed();
                    dim(ui, "Velocity");
                    edit.changed |= ui
                        .add(egui::DragValue::new(velocity).range(1..=127))
                        .changed();
                });
            });
        }
        Action::MidiCc {
            output,
            controller,
            on,
            off,
            channel,
        } => {
            ui.horizontal_wrapped(|ui| send_to(ui, id, output, s, edit));
            ui.horizontal_wrapped(|ui| {
                dim(ui, "Controller");
                edit.changed |= ui
                    .add(egui::DragValue::new(controller).range(0..=127))
                    .changed();
                dim(ui, "to");
                edit.changed |= ui.add(egui::DragValue::new(on).range(0..=127)).changed();
                dim(ui, "then back to");
                edit.changed |= ui.add(egui::DragValue::new(off).range(0..=127)).changed();
                dim(ui, "· channel");
                edit.changed |= ui
                    .add(egui::DragValue::new(channel).range(1..=16))
                    .changed();
            });
        }
        Action::MidiProgram {
            output,
            program,
            channel,
            ..
        } => {
            ui.horizontal_wrapped(|ui| {
                send_to(ui, id, output, s, edit);
                dim(ui, "pattern");
                edit.changed |= ui
                    .add(egui::DragValue::new(program).range(1..=128))
                    .changed();
            });
            egui::CollapsingHeader::new(
                RichText::new(format!("Channel {channel}"))
                    .size(11.5)
                    .color(pal::TEXT_FAINT),
            )
            .id_salt(("program-details", id))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    dim(ui, "Channel");
                    edit.changed |= ui
                        .add(egui::DragValue::new(channel).range(1..=16))
                        .changed();
                });
            });
        }
        Action::MidiClock {
            output,
            send_start,
            send_stop,
            ..
        } => {
            ui.horizontal_wrapped(|ui| send_to(ui, id, output, s, edit));
            let mut transport = *send_start || *send_stop;
            if ui
                .checkbox(&mut transport, "Start and stop the gear with the music")
                .changed()
            {
                *send_start = transport;
                *send_stop = transport;
                edit.changed = true;
            }
        }
        Action::LinkSync { transport, .. } => {
            edit.changed |= ui
                .checkbox(transport, "Start and stop Link playback too")
                .changed();
            if !s.link_connected {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(pal::WARN, "Ableton Link isn't set up.");
                    if ui.small_button("Set Up Link…").clicked() {
                        edit.go_to = Some(Page::Link);
                    }
                });
            }
        }
        Action::Osc {
            host,
            port,
            address,
            args,
            ..
        } => {
            widgets::form(ui, ("osc-form", id), |f| {
                f.row("Send to", |ui| {
                    edit.changed |= ui
                        .add(
                            egui::TextEdit::singleline(host)
                                .hint_text("127.0.0.1")
                                .desired_width(110.0),
                        )
                        .changed();
                    dim(ui, "port");
                    edit.changed |= ui
                        .add(egui::DragValue::new(port).range(1..=65535))
                        .changed();
                });
                f.row("Address", |ui| {
                    edit.changed |= ui
                        .add(
                            egui::TextEdit::singleline(address)
                                .hint_text("/lights/scene")
                                .desired_width(180.0),
                        )
                        .changed()
                });
                f.row("Values", |ui| {
                    edit.changed |= ui
                        .add(
                            egui::TextEdit::singleline(args)
                                .hint_text("{deck} \"{title}\"")
                                .desired_width(180.0),
                        )
                        .changed()
                });
            });
            let tips: String = PLACEHOLDERS
                .iter()
                .map(|(p, what)| format!("{p}  {what}"))
                .collect::<Vec<_>>()
                .join("\n");
            widgets::hint(ui, "For apps that take OSC. {deck}, {bpm}, {title} and friends fill in live details; hover for the list.").on_hover_text(tips);
        }
        Action::Recording { start, .. } => {
            ui.horizontal(|ui| {
                edit.changed |= widgets::segmented(
                    ui,
                    ("recording", id),
                    start,
                    &[Segment::new(true, "Start"), Segment::new(false, "Stop")],
                );
                if ui.small_button("Recorder Settings…").clicked() {
                    edit.go_to = Some(Page::Recorder);
                }
            });
        }
    }

    // When a one-off action happens, for events that last.
    if let Some(mut phase) = a.phase() {
        if lasting {
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                dim(ui, "When it");
                let start = event.start_phrase();
                let segments = [
                    Segment::new(Phase::Start, start.as_str()),
                    Segment::new(Phase::End, event.end_phrase()),
                ];
                if widgets::segmented(ui, ("phase", id), &mut phase, &segments) {
                    a.set_phase(phase);
                    edit.changed = true;
                }
            });
        }
    }
}

/// "Send to [connection]" with a button to look again. Our virtual source is
/// labelled plainly so it reads as the app itself.
fn send_to(
    ui: &mut Ui,
    id: (&String, usize),
    output: &mut Option<String>,
    s: &Surroundings,
    edit: &mut RuleEdit,
) {
    dim(ui, "Send to");
    // Fill in our virtual source (or another software port) the first time the
    // row is shown, so lights work without a separate picker step.
    if output.is_none() {
        if let Some(suggested) = crate::features::suggested_output(&s.midi_outputs) {
            *output = Some(suggested);
            edit.changed = true;
        }
    }
    edit.changed |= output_picker(ui, ("midi-output", id), output, &s.midi_outputs, 180.0);
    if widgets::icon_button(ui, "⟳", "Look for MIDI connections again").clicked() {
        edit.rescan_midi = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_names_use_c3_for_middle_c() {
        assert_eq!(note_name(60), "C3");
        assert_eq!(note_name(0), "C-2");
        assert_eq!(note_name(37), "C♯1");
        assert_eq!(note_name(127), "G8");
    }

    #[test]
    fn any_deck_follows_what_the_trigger_does() {
        let mut c = rules::blank();
        assert_eq!(c.players, PlayerChoice::Each);
        c.actions.push(Action::MidiNote {
            output: None,
            note: 60,
            velocity: 127,
            channel: 1,
        });
        refresh_any(&mut c);
        assert_eq!(
            c.players,
            PlayerChoice::Any,
            "a held light follows one deck"
        );
        c.players = PlayerChoice::Player(2);
        refresh_any(&mut c);
        assert_eq!(
            c.players,
            PlayerChoice::Player(2),
            "a chosen deck stays chosen"
        );
        let mut coded = rules::blank();
        coded.players = PlayerChoice::Any;
        coded.expressions.insert("activation".into(), "1".into());
        refresh_any(&mut coded);
        assert_eq!(
            coded.players,
            PlayerChoice::Any,
            "code keeps the choice it was written for"
        );
    }

    #[test]
    fn every_event_has_a_picker_label() {
        for e in EVENTS {
            assert!(!e.label().is_empty());
            assert!(EVENTS.iter().filter(|x| x.same_kind(e)).count() == 1);
        }
        assert_eq!(TriggerEvent::EveryBars(32).label(), "Every 32 bars");
    }
}
