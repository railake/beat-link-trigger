//! The mixer drawn as an Allen & Heath Xone:96 top panel.
//!
//! Only the channel faders and cross-fader leave over USB MIDI (see the profile);
//! EQ, filter and cue controls are drawn without a position. Positions follow a
//! simplified top-view of the real mixer (four channel strips, dual filters,
//! X/Y cross-fader).

use super::super::mixer_controls::{hw, KnobStyle};
use super::panel::{ChannelLabel, Panel, BAND, HEIGHT, T_LABEL, T_SMALL, T_TITLE};
use crate::mixer::Param;
use eframe::egui::Align2;
use std::collections::BTreeSet;

/// Panel size in units (slightly shorter than a DJM — no Beat FX column).
pub const WIDTH: f32 = 520.0;
const CH1_X: f32 = 70.0;
const PITCH: f32 = 85.0;

impl Panel<'_> {
    /// Draw the Xone:96 panel; returns the controls it shows.
    pub(super) fn draw_xone(self, labels: &[ChannelLabel]) -> BTreeSet<Param> {
        self.c.plate(self.c.span(0.0, 0.0, WIDTH, HEIGHT));
        self.xone_labels(labels);
        self.xone_filters(95.0, "FILTER 1");
        for ch in 1..=4 {
            self.xone_channel(ch);
        }
        self.xone_filters(430.0, "FILTER 2");
        self.xone_master();
        self.xone_crossfader();
        self.c.text(
            WIDTH - 8.0,
            HEIGHT - 12.0,
            "Xone:96",
            T_TITLE,
            hw::SILK,
            Align2::RIGHT_CENTER,
        );
        self.take_drawn()
    }

    fn xone_labels(&self, labels: &[ChannelLabel]) {
        for label in labels {
            let x = CH1_X + (f32::from(label.channel) - 1.0) * PITCH;
            let tape = self.c.span(x - 28.0, -BAND + 3.0, x + 28.0, -4.0);
            self.c.tape(tape);
            self.c.text(
                tape.center().x,
                tape.center().y,
                &label.title,
                4.0,
                hw::PANEL,
                Align2::CENTER_CENTER,
            );
            self.hover(tape, ("channel-label", label.channel), label.tooltip.clone());
        }
    }

    fn xone_channel(&self, ch: u8) {
        let x = CH1_X + (f32::from(ch) - 1.0) * PITCH;
        self.label(x, 28.0, &format!("CH{ch}"), T_TITLE);
        // EQ and filter are not in the MIDI map — drawn without a position.
        for (y, name) in [(55.0, "HI"), (95.0, "MID"), (135.0, "LOW")] {
            self.label(x, y - 14.0, name, T_SMALL);
            self.fixed_knob(x, y, 9.0, KnobStyle::Ribbed, &format!("CH{ch} {name}"));
        }
        self.label(x, 168.0, "FILTER", T_SMALL);
        self.fixed_knob(x, 188.0, 11.0, KnobStyle::Ribbed, &format!("CH{ch} FILTER"));
        self.fixed_button(x, 230.0, 28.0, 14.0, "CUE", &format!("CH{ch} CUE"));
        // Fader — the one control the Xone reports.
        for i in 0..=10 {
            let y = 400.0 - 120.0 * i as f32 / 10.0;
            self.c
                .text(x + 28.0, y, &i.to_string(), 3.0, hw::SILK_DIM, Align2::CENTER_CENTER);
        }
        let fader = Param::Fader(ch);
        let value = self.read(fader).map(|r| f32::from(r.value.min(127)) / 127.0);
        let rect = self.c.fader(x, 280.0, 400.0, value, self.glow(fader));
        self.hover(rect, fader, self.tip(fader));
        // Cross-fader assign is local on the Xone (not sent over MIDI).
        for (dx, text) in [(-12.0, "X"), (0.0, "/"), (12.0, "Y")] {
            self.small(x + dx, 430.0, text);
        }
        self.fixed_button(x, 448.0, 36.0, 12.0, "X / Y", &format!("CH{ch} CROSSFADER ASSIGN"));
    }

    fn xone_filters(&self, x: f32, title: &str) {
        self.c.frame(x - 32.0, 40.0, x + 32.0, 220.0);
        self.label(x, 50.0, title, T_LABEL);
        self.fixed_knob(x, 80.0, 10.0, KnobStyle::Ribbed, &format!("{title} FREQ"));
        self.small(x, 98.0, "FREQ");
        self.fixed_knob(x, 125.0, 8.0, KnobStyle::Plain, &format!("{title} RES"));
        self.small(x, 140.0, "RES");
        self.fixed_button(x, 165.0, 28.0, 14.0, "ON", &format!("{title} ON"));
        self.fixed_button(x, 190.0, 28.0, 14.0, "HPF", &format!("{title} HPF/LPF"));
    }

    fn xone_master(&self) {
        let x = WIDTH / 2.0;
        self.label(x, 480.0, "MASTER", T_SMALL);
        self.fixed_knob(x - 40.0, 510.0, 10.0, KnobStyle::Ribbed, "MASTER LEVEL");
        self.small(x - 40.0, 528.0, "LEVEL");
        self.fixed_knob(x + 40.0, 510.0, 10.0, KnobStyle::Ribbed, "BOOTH LEVEL");
        self.small(x + 40.0, 528.0, "BOOTH");
    }

    fn xone_crossfader(&self) {
        let center = (CH1_X + CH1_X + 3.0 * PITCH) / 2.0;
        self.label(center - 70.0, 560.0, "X", T_TITLE);
        self.label(center + 70.0, 560.0, "Y", T_TITLE);
        let param = Param::Crossfader;
        let value = self.read(param).map(|r| f32::from(r.value.min(127)) / 127.0);
        let rect = self
            .c
            .crossfader(center - 50.0, center + 50.0, 560.0, value, self.glow(param));
        self.hover(rect, param, self.tip(param));
    }
}

/// Panel width for the Xone:96.
pub fn width() -> f32 {
    WIDTH
}
