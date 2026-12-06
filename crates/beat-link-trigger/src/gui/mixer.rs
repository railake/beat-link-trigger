//! The Mixer page: a DJM mixer drawn as its top panel (see [`panel`]), every
//! fader, knob, button and effect showing what the mixer reports over its USB
//! MIDI output. Each strip is labelled with the player on that channel, and on
//! the air and audio presence come from the mixer's DJ Link reports.
//!
//! A DJM sends its controls only while its MIDI ON/OFF button is lit, and then
//! only as they move, so controls start without a position and fill in as they
//! are touched. Anything the mixer reports that the drawing has no place for is
//! listed under it, and the activity log shows every message.

mod panel;
mod sections;
mod xone;

use super::mixer_controls::{self as mc, Canvas};
use super::theme::pal;
use super::widgets;
use super::Gui;
use crate::mixer::{
    Connection, Logged, MixerState, Param, PortChoice, Profile, ProfileChoice, Reading, NO_OPTION,
};
use crate::overlay::DeviceInfo;
use eframe::egui::{self, vec2, CornerRadius, Frame, Margin, RichText, Sense, Stroke, Ui};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// How many activity lines to show.
const ACTIVITY_LINES: usize = 60;
/// The panel's scale (points per unit) limits. The panel shrinks to fit the
/// page so the faders stay in view, but not below the point where its print
/// can't be read (it scrolls instead); nor does it grow past the size of a
/// real mixer on a large screen.
const MIN_SCALE: f32 = 1.0;
const MAX_SCALE: f32 = 2.3;

/// A control's value in words, for tooltips and the other-controls list.
fn describe(param: Param, reading: Option<Reading>, profile: &Profile) -> String {
    let Some(r) = reading else {
        return format!("{}: not reported yet. The mixer sends a control's position when it moves (with MIDI ON/OFF lit).", param.label());
    };
    format!("{}: {}", param.label(), value_text(param, r.value, profile))
}

fn value_text(param: Param, value: u16, profile: &Profile) -> String {
    match param {
        Param::Input(_)
        | Param::BeatFx
        | Param::BeatFxChannel
        | Param::ColorFx
        | Param::SendReturnChannel => {
            if value == NO_OPTION {
                "off".into()
            } else {
                profile.option_label(param, value)
            }
        }
        Param::CueA(_)
        | Param::CueB(_)
        | Param::MasterCueA
        | Param::MasterCueB
        | Param::LinkCueA
        | Param::LinkCueB
        | Param::BeatFxOn
        | Param::BeatFxQuantize
        | Param::BeatFxAuto
        | Param::BeatFxLow
        | Param::BeatFxMid
        | Param::BeatFxHigh
        | Param::MicOn
        | Param::MicTalkover
        | Param::MicReverb
        | Param::SendReturnOn
        | Param::XPadPress
        | Param::BeatLeft
        | Param::BeatRight
        | Param::Tap => if value > 0 { "on" } else { "off" }.into(),
        Param::CrossfaderAssign(_) => ["A", "THRU", "B"][mc::three_way_position(value)].into(),
        Param::ChannelFaderCurve | Param::CrossfaderCurve => {
            format!("position {}", mc::three_way_position(value) + 1)
        }
        Param::EqCurve => if value >= 64 { "EQ" } else { "ISOLATOR" }.into(),
        Param::SendReturnSource => if value >= 64 { "USB" } else { "RETURN" }.into(),
        Param::BeatFxTime => format!("{value} of 16383"),
        Param::Knob(_, k) if k.is_eq() && value == 0 => "0 of 127 (kill)".into(),
        Param::Knob(_, k) if k.centered() && (63..=64).contains(&value) => {
            format!("{value} of 127 (center)")
        }
        Param::Balance | Param::PhonesMixA | Param::PhonesMixB if (63..=64).contains(&value) => {
            format!("{value} of 127 (center)")
        }
        _ => format!("{value} of 127"),
    }
}

/// The labels above each strip: who is on that channel.
fn channel_labels(profile: &Profile, devices: &[DeviceInfo]) -> Vec<panel::ChannelLabel> {
    (1..=profile.channels)
        .map(|ch| {
            match devices
                .iter()
                .find(|d| d.number == ch && d.status.is_some())
            {
                Some(d) => {
                    let playing = d.status.as_ref().is_some_and(|s| s.is_playing());
                    let meta = d.track.as_ref().and_then(|t| t.metadata.as_ref());
                    let title = meta.map(|m| m.title.clone()).filter(|t| !t.is_empty());
                    let artist = meta
                        .and_then(|m| m.artist.as_ref())
                        .map(|a| a.label.clone())
                        .filter(|a| !a.is_empty());
                    let track = match (&title, &artist) {
                        (Some(t), Some(a)) => format!(": {t} by {a}"),
                        (Some(t), None) => format!(": {t}"),
                        _ => String::new(),
                    };
                    panel::ChannelLabel {
                        channel: ch,
                        title: title.unwrap_or_else(|| d.name.clone()),
                        tooltip: format!(
                            "Player {ch} ({}){track}{}",
                            d.name,
                            if playing { ", playing" } else { "" }
                        ),
                        playing,
                    }
                }
                None => panel::ChannelLabel {
                    channel: ch,
                    title: "No player".into(),
                    tooltip: format!("No player {ch} on the network"),
                    playing: false,
                },
            }
        })
        .collect()
}

impl Gui {
    pub(super) fn mixer_page(&mut self, ui: &mut Ui) {
        let monitor = &self.app.mixer;
        let now = Instant::now();
        let state = monitor.snapshot();
        let profile = monitor.profile();
        let connection = monitor.connection();
        let midi_off =
            matches!(connection, Connection::Connected { .. }) && state.last_message.is_none();
        self.mixer_header(ui, &state, profile, &connection, now);
        if midi_off {
            midi_off_banner(ui, profile, state.clock_running(now));
        }
        ui.add_space(8.0);
        let labels = channel_labels(profile, &self.app.devices());
        let width = if profile.model.starts_with("Xone") {
            xone::width()
        } else {
            panel::width(profile.channels)
        };
        let view = ui.available_size();
        // When the page is wider than the panel, keep a side column for the
        // activity log so it isn't pushed below the fold by empty space.
        const SIDE_MIN: f32 = 260.0;
        let side_w = if view.x > width * MIN_SCALE + SIDE_MIN + 24.0 {
            (view.x
                - width
                    * ((view.y - 4.0) / (panel::HEIGHT + panel::BAND)).clamp(MIN_SCALE, MAX_SCALE)
                - 24.0)
                .clamp(SIDE_MIN, 420.0)
        } else {
            0.0
        };
        let scale = ((view.x - side_w - 8.0) / width)
            .min((view.y - 4.0) / (panel::HEIGHT + panel::BAND))
            .clamp(MIN_SCALE, MAX_SCALE);
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut drawn = BTreeSet::new();
                if side_w > 0.0 {
                    ui.horizontal_top(|ui| {
                        let (rect, _) = ui.allocate_exact_size(
                            vec2(width, panel::HEIGHT + panel::BAND) * scale,
                            Sense::hover(),
                        );
                        let painter = ui.painter_at(rect.expand(4.0));
                        let canvas =
                            Canvas::new(&painter, rect.min + vec2(0.0, panel::BAND * scale), scale);
                        drawn = panel::Panel::new(ui, canvas, &state, profile, now, midi_off)
                            .draw(&labels);
                        ui.add_space(12.0);
                        ui.allocate_ui_with_layout(
                            vec2(side_w, panel::HEIGHT * scale),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                other_controls(ui, &state, profile, &drawn, now);
                                activity(ui, &state, profile, now, true);
                            },
                        );
                    });
                } else {
                    let (rect, _) = ui.allocate_exact_size(
                        vec2(width, panel::HEIGHT + panel::BAND) * scale,
                        Sense::hover(),
                    );
                    let painter = ui.painter_at(rect.expand(4.0));
                    let canvas =
                        Canvas::new(&painter, rect.min + vec2(0.0, panel::BAND * scale), scale);
                    drawn =
                        panel::Panel::new(ui, canvas, &state, profile, now, midi_off).draw(&labels);
                    ui.add_space(14.0);
                    other_controls(ui, &state, profile, &drawn, now);
                    activity(ui, &state, profile, now, false);
                }
                ui.add_space(6.0);
                let layout = match profile.model {
                    "DJM-A9" | "Xone:96" => String::new(),
                    "DJM-V10" => " Six-channel V10 layout with isolator, filter and send FX.".into(),
                    "DJM-900NXS2" => " Drawn from the A9 panel without dual headphones or Color Lock.".into(),
                    other => format!(" The panel follows a DJM-A9 layout; the {other}'s own layout differs."),
                };
                widgets::hint(
                    ui,
                    format!(
                        "Decoded with the {} map ({} messages), from {}.{layout}",
                        profile.model,
                        profile.message_count(),
                        profile.source
                    ),
                );
            });
        if state
            .last_change()
            .is_some_and(|t| now.saturating_duration_since(t) < mc::GLOW)
        {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        } else if midi_off {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
        }
    }

    fn mixer_header(
        &mut self,
        ui: &mut Ui,
        state: &MixerState,
        profile: &'static Profile,
        connection: &Connection,
        now: Instant,
    ) {
        let monitor = &self.app.mixer;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                widgets::page_title(ui, "Mixer", &format!("The {}'s faders, knobs and effects as it reports them over USB MIDI, with on the air from DJ Link.", profile.model));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let choice = monitor.profile_choice();
                let label = match choice {
                    ProfileChoice::Auto => format!("Auto: {}", profile.model),
                    ProfileChoice::Model(m) => m.to_string(),
                };
                egui::ComboBox::from_id_salt("mixer-profile").selected_text(label).width(150.0).show_ui(ui, |ui| {
                    if ui.selectable_label(choice == ProfileChoice::Auto, "Automatic").on_hover_text("Recognize the model from the MIDI input's name or the mixer's DJ Link name").clicked() {
                        monitor.set_profile_choice(ProfileChoice::Auto);
                    }
                    for p in crate::mixer::profiles::all() {
                        if ui.selectable_label(choice == ProfileChoice::Model(p.model), p.model).clicked() {
                            monitor.set_profile_choice(ProfileChoice::Model(p.model));
                        }
                    }
                });
                let port = monitor.port_choice();
                let port_label = match &port {
                    PortChoice::Auto => "Any mixer input".to_string(),
                    PortChoice::Named(n) => n.clone(),
                    PortChoice::Off => "Off".to_string(),
                };
                egui::ComboBox::from_id_salt("mixer-port").selected_text(port_label).width(170.0).show_ui(ui, |ui| {
                    if ui.selectable_label(port == PortChoice::Auto, "Any mixer input").on_hover_text("Listen to the first MIDI input named after a DJM or Xone mixer").clicked() {
                        monitor.set_port_choice(PortChoice::Auto);
                    }
                    for name in monitor.ports() {
                        let selected = port == PortChoice::Named(name.clone());
                        if ui.selectable_label(selected, &name).clicked() {
                            monitor.set_port_choice(PortChoice::Named(name));
                        }
                    }
                    if ui.selectable_label(port == PortChoice::Off, "Off").clicked() {
                        monitor.set_port_choice(PortChoice::Off);
                    }
                });
                let (text, color, on, tip) = match connection {
                    Connection::Connected { port } => {
                        let channel = state.midi_channel.map(|c| format!(" · CH {c}")).unwrap_or_default();
                        (format!("MIDI{channel}"), pal::OK.get(), true, format!("Listening to {port}"))
                    }
                    Connection::Searching => ("NO MIXER MIDI".to_string(), pal::WARN.get(), false, "No MIDI input named after a DJM. Connect the mixer's USB port, or choose an input.".to_string()),
                    Connection::Off => ("MIDI OFF".to_string(), pal::TEXT_FAINT.get(), false, "Not listening to any MIDI input".to_string()),
                    Connection::Failed { port, error } => ("MIDI ERROR".to_string(), pal::ERR.get(), true, format!("Unable to open {port}: {error}")),
                    Connection::Unavailable => ("NO MIDI SUPPORT".to_string(), pal::TEXT_FAINT.get(), false, "This build has no MIDI support".to_string()),
                };
                widgets::state_pill(ui, &text, color, on, false).on_hover_text(tip);
                match state.link_report(now) {
                    Some(link) => {
                        widgets::state_pill(ui, "DJ LINK", pal::SYNC, true, false).on_hover_text(format!("On-air report from {} (device {})", link.mixer_name, link.device_number));
                    }
                    None => {
                        widgets::state_pill(ui, "DJ LINK", pal::SYNC, false, false).on_hover_text("No on-air report from a mixer on the DJ Link network");
                    }
                }
            });
        });
        let known = state.known().count();
        let hint = match connection {
            Connection::Connected { .. } if state.last_message.is_some() && known < 6 => Some("Controls show their position the first time they move; untouched ones are drawn without one."),
            Connection::Searching => Some("Connect the mixer's USB port to this computer (it appears as a MIDI input named after the mixer), or choose another input. On-air still comes from DJ Link."),
            _ => None,
        };
        if let Some(hint) = hint {
            widgets::hint(ui, hint);
        }
    }
}

/// Explains that the mixer's MIDI is off: connected, but no control messages.
fn midi_off_banner(ui: &mut Ui, profile: &Profile, clock: bool) {
    ui.add_space(6.0);
    Frame::new()
        .fill(pal::BG_CARD.get())
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 10))
        .stroke(Stroke::new(1.0_f32, pal::WARN.get()))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(format!("Press MIDI ON/OFF on the {}", profile.model)).size(14.0).strong().color(pal::TEXT));
            let heard = if clock { "Only its tempo clock is arriving: " } else { "Nothing has arrived yet: " };
            let place = if profile.model == "DJM-A9" { " (top left, in the small MIDI section above SOUND COLOR FX; it lights when on)" } else { "" };
            ui.label(
                RichText::new(format!("{heard}the mixer sends its faders, knobs and buttons over USB only while its MIDI ON/OFF button is on{place}. Then each control shows its position the first time it moves."))
                    .size(12.0)
                    .color(pal::TEXT_DIM),
            );
        });
}

/// Controls the mixer has reported that the drawing has no place for.
fn other_controls(
    ui: &mut Ui,
    state: &MixerState,
    profile: &Profile,
    drawn: &BTreeSet<Param>,
    now: Instant,
) {
    let mut others: Vec<(Param, Reading)> =
        state.known().filter(|(p, _)| !drawn.contains(p)).collect();
    if others.is_empty() {
        return;
    }
    others.sort_by_key(|(p, _)| *p);
    widgets::group(ui, "Other controls", |ui| {
        egui::Grid::new("mixer-other-controls")
            .num_columns(4)
            .spacing(vec2(18.0, 4.0))
            .show(ui, |ui| {
                for (i, (param, reading)) in others.iter().enumerate() {
                    let color = if mc::glow(Some(reading.changed), now) > 0.0 {
                        pal::ACCENT.get()
                    } else {
                        pal::TEXT.get()
                    };
                    ui.label(
                        RichText::new(param.label())
                            .size(11.0)
                            .color(pal::TEXT_FAINT),
                    );
                    ui.label(
                        RichText::new(value_text(*param, reading.value, profile))
                            .size(11.5)
                            .color(color),
                    );
                    if i % 2 == 1 {
                        ui.end_row();
                    }
                }
            });
    });
}

/// The most recent messages from the mixer, decoded.
fn activity(ui: &mut Ui, state: &MixerState, profile: &Profile, now: Instant, open: bool) {
    let unmapped = state.unmapped().count();
    let title = if unmapped > 0 {
        format!(
            "Activity · {unmapped} unrecognized message{}",
            if unmapped == 1 { "" } else { "s" }
        )
    } else {
        "Activity".to_string()
    };
    egui::CollapsingHeader::new(RichText::new(title).size(12.0).color(pal::TEXT_DIM))
        .id_salt("mixer-activity")
        .default_open(open)
        .show(ui, |ui| {
            let lines: Vec<&Logged> = state.recent().rev().take(ACTIVITY_LINES).collect();
            if lines.is_empty() {
                widgets::hint(
                    ui,
                    "Nothing yet. With MIDI ON/OFF lit on the mixer, move a control.",
                );
                return;
            }
            egui::Grid::new("mixer-activity-grid")
                .num_columns(3)
                .spacing(vec2(14.0, 2.0))
                .striped(true)
                .show(ui, |ui| {
                    for line in lines {
                        let age = now.saturating_duration_since(line.at).as_secs_f32();
                        ui.label(
                            RichText::new(format!("{age:5.1} s"))
                                .size(11.0)
                                .color(pal::TEXT_FAINT)
                                .family(egui::FontFamily::Monospace),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{:02X} {:02X} {:02X}",
                                line.bytes[0], line.bytes[1], line.bytes[2]
                            ))
                            .size(11.0)
                            .color(pal::TEXT_DIM)
                            .family(egui::FontFamily::Monospace),
                        );
                        match &line.meaning {
                            Some(m) => ui.label(RichText::new(m).size(11.5).color(pal::TEXT)),
                            None => ui.label(
                                RichText::new(format!("not in the {} map", profile.model))
                                    .size(11.5)
                                    .color(pal::WARN),
                            ),
                        };
                        ui.end_row();
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixer::{profiles, Knob};

    #[test]
    fn values_read_the_way_the_mixer_labels_them() {
        let a9 = profiles::find("DJM-A9").unwrap();
        assert_eq!(
            value_text(Param::Knob(1, Knob::Low), 0, a9),
            "0 of 127 (kill)"
        );
        assert_eq!(
            value_text(Param::Knob(1, Knob::Mid), 64, a9),
            "64 of 127 (center)"
        );
        assert_eq!(value_text(Param::Knob(1, Knob::Trim), 64, a9), "64 of 127");
        assert_eq!(value_text(Param::CrossfaderAssign(2), 64, a9), "THRU");
        assert_eq!(value_text(Param::BeatFx, 1, a9), "ECHO");
        assert_eq!(value_text(Param::ColorFx, NO_OPTION, a9), "off");
        assert_eq!(value_text(Param::EqCurve, 127, a9), "EQ");
        assert_eq!(value_text(Param::SendReturnSource, 127, a9), "USB");
        assert_eq!(value_text(Param::MicTalkover, 127, a9), "on");
    }
}
