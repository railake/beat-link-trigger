//! The DJM-A9 panel's columns beside the channel strips: USB, MIC, the
//! phantom power, Bluetooth, MIDI, Sound Color FX and headphones A column, the
//! master and booth column, MULTI I/O, and Beat FX. Positions are the panel
//! units described in [`super::panel`].

use super::super::mixer_controls::{hw, KnobStyle};
use super::panel::{Panel, T_LABEL, T_SMALL, T_TITLE};
use crate::mixer::{Param, NO_OPTION};
use eframe::egui::{vec2, Align2, Color32, CornerRadius, Pos2, Rect, Shape, Stroke};
use std::f32::consts::PI;

impl Panel<'_> {
    /// The USB A and B ports (decoration).
    pub(super) fn usb_section(&self) {
        if !self.photo_plate() {
            self.c.frame(9.0, 22.0, 134.0, 76.0);
        }
        self.label(40.0, 31.0, "USB A", T_SMALL);
        self.label(109.0, 31.0, "USB B", T_SMALL);
        // Photo plate already shows the ports and USB B cover.
        if !self.photo_plate() {
            self.c.port(27.0, 57.0, 11.0, 11.0);
            self.c.port(51.0, 62.0, 10.0, 4.5);
            self.c.cover(self.c.span(86.0, 42.0, 131.0, 72.0));
        }
    }

    /// The microphone column at the far left.
    pub(super) fn mic_column(&self) {
        let x = 39.0;
        self.label(x, 91.0, "MIC", T_LABEL);
        for (y, n) in [(109.0, "1"), (145.0, "2")] {
            self.label(19.0, y, n, T_LABEL);
            self.fixed_knob(x, y, 7.0, KnobStyle::Plain, &format!("MIC {n} LEVEL"));
            self.small(x - 8.0, y + 13.0, "−∞");
            self.small(x + 8.0, y + 13.0, "0");
        }
        if !self.photo_plate() {
            self.c
                .text(21.0, 188.0, "HI", T_SMALL, hw::SILK, Align2::CENTER_CENTER);
        }
        self.knob(x, 188.0, 7.0, Param::MicHigh, KnobStyle::Plain, true);
        if !self.photo_plate() {
            self.c
                .text(19.0, 224.0, "LOW", T_SMALL, hw::SILK, Align2::CENTER_CENTER);
        }
        self.knob(x, 224.0, 7.0, Param::MicLow, KnobStyle::Plain, true);
        self.small(58.0, 206.0, "EQ");
        self.label(x, 254.0, "TALKOVER", T_SMALL);
        self.round_button(x, 265.0, 4.5, "", Param::MicTalkover, hw::LED_ORANGE);
        self.label(x, 287.0, "MIC FX", T_LABEL);
        for (y, label, name) in [
            (302.0, "ECHO", "MIC FX ECHO"),
            (333.0, "PITCH", "MIC FX PITCH"),
            (364.0, "MEGA-\nPHONE", "MIC FX MEGAPHONE"),
        ] {
            self.fixed_button(x, y, 23.0, 14.0, label, name);
        }
        self.label(x, 387.0, "PARAMETER", T_SMALL);
        self.knob(
            x,
            405.0,
            10.0,
            Param::MicFxParameter,
            KnobStyle::Ribbed,
            false,
        );
        self.small(x - 13.0, 422.0, "LOW");
        self.small(x + 13.0, 422.0, "HI");
        self.label(x, 443.0, "MIC REVERB", T_SMALL);
        self.button(x, 458.0, 20.0, 11.0, "ON", Param::MicReverb, hw::LED_ORANGE);
        self.label(x, 476.0, "PARAMETER", T_SMALL);
        self.fixed_knob(x, 495.0, 10.0, KnobStyle::Ribbed, "MIC REVERB PARAMETER");
        self.small(x - 13.0, 511.0, "MIN");
        self.small(x + 13.0, 511.0, "MAX");
        self.small(x, 535.0, "BEAT FX");
        self.read(Param::BeatFxOn);
        let rect = self
            .c
            .indicator(x, 544.0, 6.0, 2.6, self.fx_applied_to("MIC"), hw::LED_RED);
        self.hover(
            rect.expand(self.c.len(2.0)),
            "mic-fx",
            "Lights when Beat FX is on and applied to MIC",
        );
        self.label(x, 560.0, "MIC", T_LABEL);
        self.small(x, 567.0, "PUSH TO TALK");
        self.round_button(x, 584.0, 8.5, "ON", Param::MicOn, hw::LED_RED);
    }

    /// Phantom power, Bluetooth, MIDI, Sound Color FX and headphones A.
    pub(super) fn utility_column(&self) {
        let x = 111.0;
        self.c.frame(78.0, 90.0, 140.0, 120.0);
        self.small(x, 95.0, "PHANTOM POWER");
        self.fixed_button(x, 110.0, 21.0, 11.0, "+48V", "MIC 1 PHANTOM POWER (+48V)");

        self.c.frame(88.0, 125.0, 136.0, 159.0);
        self.small(x, 130.0, "BLUETOOTH");
        self.small(x, 137.0, "PAIRING");
        self.fixed_button(x, 149.0, 21.0, 11.0, "BT", "BLUETOOTH PAIRING");

        self.midi_section(x);

        let phones_top = if self.profile.model == "DJM-V10" {
            // No Sound Color FX — master filter and send FX sit here instead.
            self.label(x, 240.0, "FILTER", T_LABEL);
            self.knob(x, 265.0, 11.0, Param::MasterFilter, KnobStyle::Ribbed, true);
            self.small(x - 14.0, 283.0, "LOW");
            self.small(x + 14.0, 283.0, "HI");
            self.label(x, 302.0, "RESONANCE", T_SMALL);
            self.knob(x, 320.0, 8.0, Param::FilterResonance, KnobStyle::Ribbed, false);
            self.label(x, 345.0, "SEND FX", T_LABEL);
            self.knob(x, 365.0, 7.5, Param::SendTone, KnobStyle::Plain, false);
            self.small(x, 380.0, "TONE");
            self.knob(x, 398.0, 7.5, Param::SendTime, KnobStyle::Plain, false);
            self.small(x, 413.0, "TIME");
            430.0
        } else if !self.profile.color_fx.is_empty() {
            self.label(110.0, 240.0, "SOUND COLOR FX", T_LABEL);
            self.small(106.0, 253.0, "CENTER LOCK");
            self.small(104.0, 263.0, "OFF");
            self.small(125.0, 263.0, "ON");
            let rect = self.c.slide_switch(114.5, 271.0, 14.0, 7.0, 2, None, false, 0.0);
            self.hover(
                rect,
                "center-lock",
                "COLOR CENTER LOCK: the mixer doesn't send this over MIDI (as far as BLT knows).",
            );
            let names = self.profile.color_fx;
            let rows = [302.0, 333.0, 364.0];
            for (i, name) in names.iter().enumerate().take(6) {
                let (bx, by) = (if i % 2 == 0 { 96.0 } else { 127.0 }, rows[i / 2]);
                let label = name.replacen(' ', "\n", 1);
                self.option_button(bx, by, 23.0, 14.0, &label, Param::ColorFx, i as u16, hw::LED_WHITE);
            }
            self.label(x, 387.0, "PARAMETER", T_SMALL);
            self.knob(x, 405.0, 10.0, Param::ColorFxParameter, KnobStyle::Ribbed, false);
            self.small(x - 13.0, 422.0, "MIN");
            self.small(x + 13.0, 422.0, "MAX");
            443.0
        } else {
            443.0
        };

        // Headphones A (same compact spacing as B; jacks sit under LEVEL).
        self.headphones(x, phones_top, "A", Param::LinkCueA, Param::PhonesMixA, Param::PhonesLevelA);
        let jack_y = phones_top + 105.0;
        self.small(x, jack_y, "PHONES A");
        self.c.jack(x, jack_y + 14.0, 4.0);
        self.c.jack(x, jack_y + 38.0, 6.5);
    }

    /// MIDI ON/OFF and START/STOP. The mixer sends nothing while MIDI is off
    /// except its clock, so ON is known only once a control message arrives;
    /// while only the clock arrives the button is ringed to point at it.
    fn midi_section(&self, x: f32) {
        self.c.frame(88.0, 163.0, 136.0, 226.0);
        self.small(x, 168.0, "MIDI");
        self.small(x, 176.0, "ON/OFF");
        let on = self.state.last_message.map(|_| true);
        let rect = self
            .c
            .button(x, 188.0, 21.0, 11.0, "MIDI", on, hw::LED_ORANGE, 0.0);
        if self.midi_off {
            let t = self.ui.input(|i| i.time) as f32;
            let pulse = 0.35 + 0.65 * (0.5 + 0.5 * (t * 2.0 * PI / 1.4).sin());
            let ring = Stroke::new(
                self.c.len(1.1).max(2.0),
                hw::LED_ORANGE.gamma_multiply(pulse),
            );
            self.c.painter.rect_stroke(
                rect.expand(self.c.len(1.8)),
                CornerRadius::same(4),
                ring,
                eframe::egui::StrokeKind::Outside,
            );
        }
        let text = match on {
            Some(_) => "MIDI ON/OFF is on: the mixer is sending its controls.".to_string(),
            None if self.midi_off => "Press MIDI ON/OFF on the mixer so it lights. Until then it sends only its tempo clock, not its faders, knobs and buttons.".to_string(),
            None => "MIDI ON/OFF: on once the mixer sends a control message.".to_string(),
        };
        self.hover(rect, "midi-on", text);

        self.small(x, 206.0, "START/STOP");
        let started = self.state.midi_started;
        let rect = self
            .c
            .button(x, 218.0, 21.0, 11.0, "START", started, hw::LED_GREEN, 0.0);
        self.hover(
            rect,
            "midi-start",
            match started {
                Some(true) => "MIDI START/STOP: started",
                Some(false) => "MIDI START/STOP: stopped",
                None => "MIDI START/STOP: lights after the mixer sends MIDI start",
            },
        );
    }

    /// A headphones section: LINK CUE, MONO SPLIT, MIX and LEVEL.
    ///
    /// Spaced to match the DJM-A9 top panel (product photos, not just the
    /// manual drawing): MIX and LEVEL sit tight, with the LEVEL silk clear of
    /// the EQ CURVE row under headphones B.
    fn headphones(&self, x: f32, top: f32, side: &str, link: Param, mix: Param, level: Param) {
        self.label(x, top, &format!("HEADPHONES {side}"), T_LABEL);
        self.button(
            x - 15.5,
            top + 13.0,
            22.0,
            11.0,
            "LINK\nCUE",
            link,
            hw::LED_ORANGE,
        );
        self.fixed_button(
            x + 15.5,
            top + 13.0,
            22.0,
            11.0,
            "MONO\nSPLIT",
            &format!("HEADPHONES {side} MONO SPLIT"),
        );
        self.label(x, top + 30.0, "MIX", T_SMALL);
        self.knob(x, top + 44.0, 7.5, mix, KnobStyle::Plain, true);
        self.small(x - 12.0, top + 58.0, "CUE");
        self.small(x + 13.0, top + 58.0, "MASTER");
        self.label(x, top + 66.0, "LEVEL", T_SMALL);
        self.knob(x, top + 80.0, 7.5, level, KnobStyle::Plain, false);
        self.small(x - 10.0, top + 93.0, "−∞");
        self.small(x + 10.0, top + 93.0, "0");
    }

    /// Master level and meters, booth, master cue, headphones B, EQ curve and
    /// the fader curve switches.
    pub(super) fn master_column(&self) {
        let m = 453.0 + self.shift;
        self.label(m, 22.0, "MASTER", T_TITLE);
        self.small(m, 30.0, "LEVEL");
        self.knob(m, 47.5, 10.5, Param::MasterLevel, KnobStyle::Ribbed, false);
        self.small(m - 11.0, 64.0, "−∞");
        self.small(m + 11.0, 64.0, "+5");
        self.c
            .indicator(m, 76.0, 9.0, 2.6, Some(false), hw::LED_RED);
        if !self.photo_plate() {
            self.c.text(
                m + 6.5,
                76.0,
                "CLIP",
                2.6,
                hw::SILK_DIM,
                Align2::LEFT_CENTER,
            );
        }

        let signal = self.link().and_then(|l| l.master_signal);
        let lit = usize::from(signal == Some(true));
        let left = self.c.meter(m - 15.0, 92.0, 238.0, 3.6, 15, lit);
        let right = self.c.meter(m + 15.0, 92.0, 238.0, 3.6, 15, lit);
        self.small(m - 15.0, 86.0, "L");
        self.small(m, 86.0, "dB");
        self.small(m + 15.0, 86.0, "R");
        if !self.photo_plate() {
            for k in 0..15 {
                let db = -33 + 3 * k;
                self.c.text(
                    m,
                    238.0 - 146.0 * k as f32 / 15.0 - 4.5,
                    &db.to_string(),
                    2.6,
                    hw::SILK_DIM,
                    Align2::CENTER_CENTER,
                );
            }
        }
        let text = match signal {
            Some(true) => "Master: audio is going out (from the mixer's DJ Link report). The mixer doesn't send its meter levels.",
            Some(false) => "Master: silent (from the mixer's DJ Link report). The mixer doesn't send its meter levels.",
            None => "Master level: the mixer doesn't send its meters. A DJM-A9 reports over DJ Link whether audio is going out, which lights the bottom LEDs.",
        };
        self.hover(left.union(right), "master-meter", text);

        // On the DJM-V10 the master isolator sits with the master section (three
        // large knobs), not under headphones B — see the official top view.
        let v10 = self.profile.model == "DJM-V10";
        if v10 {
            self.label(m, 258.0, "ISOLATOR", T_LABEL);
            for (y, name, param) in [
                (278.0, "HI", Param::IsolatorHigh),
                (312.0, "MID", Param::IsolatorMid),
                (346.0, "LOW", Param::IsolatorLow),
            ] {
                self.small(m - 14.0, y, name);
                self.knob(m, y, 9.5, param, KnobStyle::Ribbed, true);
            }
        }

        // Booth (lower on the V10 to clear the isolator stack).
        let booth_eq = if v10 { 372.0 } else { 251.0 };
        self.label(m, booth_eq, "BOOTH EQ", T_SMALL);
        for (i, (name, param)) in [("HI", Param::BoothHigh), ("LOW", Param::BoothLow)]
            .into_iter()
            .enumerate()
        {
            let y = booth_eq + 16.0 + i as f32 * 30.0;
            if !self.photo_plate() {
                self.c
                    .text(m - 12.0, y, name, T_SMALL, hw::SILK, Align2::RIGHT_CENTER);
            }
            self.knob(m, y, 6.5, param, KnobStyle::Plain, true);
            self.small(m - 8.0, y + 12.0, "−12");
            self.small(m + 8.0, y + 12.0, "+6");
        }
        let booth_level = booth_eq + 65.0;
        self.label(m, booth_level, "BOOTH LEVEL", T_SMALL);
        self.knob(m, booth_level + 18.0, 9.0, Param::BoothLevel, KnobStyle::Ribbed, false);

        // Master cue.
        let cue_y = if v10 { 470.0 } else { 363.0 };
        self.small(m - 13.0, cue_y, "A");
        self.button(
            m - 13.0,
            cue_y + 9.5,
            24.0,
            12.5,
            "CUE",
            Param::MasterCueA,
            hw::LED_ORANGE,
        );
        if self.profile.phones_b {
            self.small(m + 16.0, cue_y, "B");
            self.button(
                m + 16.0,
                cue_y + 9.5,
                24.0,
                12.5,
                "CUE",
                Param::MasterCueB,
                hw::LED_BLUE,
            );
        }
        self.fx_indicator(m - 13.0, cue_y + 32.0, "MASTER");

        if self.profile.phones_b && !v10 {
            // Ends ~506; EQ CURVE starts below with a clear gap (real A9).
            self.headphones(
                m,
                408.0,
                "B",
                Param::LinkCueB,
                Param::PhonesMixB,
                Param::PhonesLevelB,
            );
        }
        // V10 headphones B sits under the booth on the real unit.
        if self.profile.phones_b && v10 {
            self.headphones(
                m,
                505.0,
                "B",
                Param::LinkCueB,
                Param::PhonesMixB,
                Param::PhonesLevelB,
            );
        }

        // Fader curves under headphones B (A9/NXS2 also keep EQ CURVE here).
        // V10's isolator is drawn above; only the fader-curve switches remain,
        // packed under headphones B so they stay inside [`HEIGHT`].
        let curves = if v10 {
            598.0
        } else if self.profile.phones_b {
            516.0
        } else {
            420.0
        };
        if v10 {
            self.small(m, curves, "CH FADER");
            self.curve_icons(m, curves + 4.5);
            self.switch(m, curves + 13.0, 22.0, 8.0, Param::ChannelFaderCurve, 3, false);
            self.small(m, curves + 24.0, "CROSSFADER");
            self.curve_icons(m, curves + 28.5);
            self.switch(m, curves + 37.0, 22.0, 8.0, Param::CrossfaderCurve, 3, false);
        } else {
            self.small(m, curves, "EQ CURVE");
            if !self.photo_plate() {
                self.c.text(m - 12.0, curves + 12.0, "ISO", T_SMALL, hw::SILK, Align2::RIGHT_CENTER);
                self.c.text(m + 12.0, curves + 12.0, "EQ", T_SMALL, hw::SILK, Align2::LEFT_CENTER);
            }
            self.switch(m, curves + 12.0, 18.0, 9.0, Param::EqCurve, 2, false);
            self.small(m, curves + 28.0, "CH FADER");
            self.curve_icons(m, curves + 33.5);
            self.switch(m, curves + 43.0, 22.0, 9.0, Param::ChannelFaderCurve, 3, false);
            self.small(m, curves + 58.0, "CROSSFADER");
            self.curve_icons(m, curves + 63.5);
            self.switch(m, curves + 73.0, 22.0, 9.0, Param::CrossfaderCurve, 3, false);
        }
    }

    /// The three curve shapes printed over a fader curve switch.
    fn curve_icons(&self, x: f32, y: f32) {
        let (h, w) = (2.0, 2.6);
        let color = hw::SILK_DIM;
        let a = x - 7.0;
        self.c.polyline(
            &[
                (a - w, y + h),
                (a - w, y - h),
                (a + w, y - h),
                (a + w, y + h),
            ],
            color,
        );
        self.c.polyline(
            &[
                (x - w, y + h),
                (x - w * 0.4, y - h),
                (x + w * 0.4, y - h),
                (x + w, y + h),
            ],
            color,
        );
        let b = x + 7.0;
        self.c.polyline(&[(b - w, y + h), (b + w, y - h)], color);
        self.c.polyline(&[(b - w, y - h), (b + w, y + h)], color);
    }

    /// MULTI I/O: send channel, insert source, send level.
    pub(super) fn multi_io(&self) {
        let s = self.shift;
        self.c.frame(488.0 + s, 15.0, 605.0 + s, 113.0);
        self.label(548.0 + s, 22.5, self.profile.send_return, T_LABEL);

        let x = 508.0 + s;
        self.small(x, 33.0, "SEND CH");
        let names = self.profile.send_channels;
        if !names.is_empty() {
            let param = Param::SendReturnChannel;
            let angles: Vec<f32> = (0..names.len())
                .map(|i| (-120.0 + 210.0 * i as f32 / (names.len().max(2) - 1) as f32).to_radians())
                .collect();
            let labels: Vec<(&str, f32)> = names
                .iter()
                .zip(&angles)
                .map(|(n, a)| (n.strip_prefix("CH").unwrap_or(n), *a))
                .collect();
            let chosen = self
                .read(param)
                .map(|r| r.value)
                .filter(|v| *v != NO_OPTION)
                .map(usize::from);
            let rect = self
                .c
                .selector(x, 55.0, 6.5, 9.5, &labels, chosen, 3.0, self.glow(param));
            self.hover(rect, param, self.tip(param));
        }

        let ix = 548.0 + s;
        self.small(ix, 33.0, "INSERT SOURCE");
        self.small(ix, 40.0, "RETURN");
        self.switch(ix, 55.0, 7.0, 15.0, Param::SendReturnSource, 2, true);
        self.small(ix, 70.5, "USB");

        self.small(584.0 + s, 33.0, "USB");
        self.c.port(584.0 + s, 55.0, 20.0, 24.0);

        self.small(x, 81.0, "SEND LEVEL");
        self.knob(
            x,
            99.0,
            8.5,
            Param::SendReturnLevel,
            KnobStyle::Ribbed,
            false,
        );
        self.small(ix, 84.0, "INSERT");
        self.c.jack(ix, 99.0, 5.5);
    }

    /// Beat FX: screen, X-PAD, beat buttons, frequency, effect select, channel
    /// select, time, level/depth and ON/OFF.
    pub(super) fn beat_fx(&self) {
        let s = self.shift;
        let cx = 548.0 + s;
        if !self.photo_plate() {
            self.c.frame(492.0 + s, 122.0, 605.0 + s, 634.0);
        }
        self.beat_fx_screen(s);

        // X-PAD: where the finger last was.
        self.small(cx, 224.0, "X-PAD");
        let pad = self.c.span(498.0 + s, 229.0, 599.0 + s, 247.0);
        let slider = Param::XPadSlider;
        let at = self
            .read(slider)
            .map(|r| f32::from(r.value.min(127)) / 127.0);
        self.c.touch_strip(pad, at, self.glow(slider));
        if !self.photo_plate() {
            for i in 1..8 {
                let x = 498.0 + s + 101.0 * i as f32 / 8.0;
                self.c.line((x, 230.5), (x, 233.0), hw::LINE);
            }
        }
        self.hover(pad, slider, self.tip(slider));

        // BEAT ◀ ▶ (triangles drawn, since the system fonts may lack them).
        self.small(cx, 272.5, "BEAT");
        for (x, param, dir) in [
            (521.6 + s, Param::BeatLeft, -1.0),
            (574.4 + s, Param::BeatRight, 1.0),
        ] {
            self.button(x, 272.5, 24.0, 11.0, "", param, hw::LED_WHITE);
            let c = self.c.pos(x, 272.5);
            let (w, h) = (self.c.len(2.4), self.c.len(2.6));
            let tip = Pos2::new(c.x + dir * w, c.y);
            let color = if self.state.is_on(param) == Some(true) {
                Color32::BLACK
            } else {
                hw::SILK
            };
            self.c.painter.add(Shape::convex_polygon(
                vec![
                    tip,
                    Pos2::new(c.x - dir * w, c.y - h),
                    Pos2::new(c.x - dir * w, c.y + h),
                ],
                color,
                Stroke::NONE,
            ));
        }
        self.small(518.7 + s, 289.0, "AUTO/TAP");
        self.round_button(518.7 + s, 304.0, 4.2, "", Param::BeatFxAuto, hw::LED_WHITE);
        self.round_button(cx, 300.0, 9.5, "TAP", Param::Tap, hw::LED_WHITE);
        self.small(577.5 + s, 289.0, "QUANTIZE");
        self.round_button(
            577.5 + s,
            304.0,
            4.2,
            "",
            Param::BeatFxQuantize,
            hw::LED_RED,
        );

        self.small(cx, 325.0, "FX FREQUENCY");
        for (x, label, param) in [
            (518.7, "LOW", Param::BeatFxLow),
            (548.0, "MID", Param::BeatFxMid),
            (577.5, "HI", Param::BeatFxHigh),
        ] {
            self.button(x + s, 337.5, 20.0, 11.0, label, param, hw::LED_WHITE);
        }

        self.effect_selector(cx);

        // CH SELECT.
        let channels = self.profile.fx_channels;
        let xs = [511.0, 535.0, 559.5, 584.0];
        for (i, name) in channels.iter().enumerate().take(8) {
            let short = match *name {
                "MASTER" => "MST",
                n => n.strip_prefix("CH").unwrap_or(n),
            };
            let y = if i < 4 { 420.0 } else { 449.0 };
            self.option_button(
                xs[i % 4] + s,
                y,
                17.0,
                10.0,
                short,
                Param::BeatFxChannel,
                i as u16,
                hw::LED_WHITE,
            );
        }
        self.small(cx, 435.0, "CH SELECT");

        self.label(cx, 474.0, "TIME", T_SMALL);
        let time = Param::BeatFxTime;
        let value = self
            .read(time)
            .map(|r| f32::from(r.value.min(16383)) / 16383.0);
        let rect = self.c.knob(
            cx,
            492.5,
            9.0,
            value,
            KnobStyle::Ribbed,
            false,
            self.glow(time),
        );
        self.hover(rect, time, self.tip(time));

        self.label(cx, 525.0, "LEVEL/DEPTH", T_SMALL);
        self.knob(cx, 546.0, 9.0, Param::BeatFxLevel, KnobStyle::Ribbed, false);
        self.small(cx - 10.0, 562.0, "MIN");
        self.small(cx + 10.0, 562.0, "MAX");
        self.label(cx, 576.0, "ON/OFF", T_SMALL);
        self.round_button(cx, 598.0, 13.0, "", Param::BeatFxOn, hw::LED_RED);
        if !self.photo_plate() {
            self.c.text(
                600.0 + s,
                627.0,
                self.profile.model,
                T_TITLE,
                hw::SILK,
                Align2::RIGHT_CENTER,
            );
        }
    }

    /// The Beat FX screen: effect, channel, tempo, level and whether it is on.
    fn beat_fx_screen(&self, s: f32) {
        let inside = self.c.screen(501.0 + s, 138.0, 594.5 + s, 204.0);
        let painter = self.c.painter;
        let pad = self.c.len(3.0);
        // The players' face, once it is installed (fonts arrive a frame after
        // they are set, and this can be the first page drawn).
        let theme_font = super::super::theme::cdj_font(1.0);
        let cdj = painter
            .ctx()
            .fonts(|f| f.families().contains(&theme_font.family));
        let font = |u: f32| {
            if cdj {
                super::super::theme::cdj_font(self.c.len(u))
            } else {
                super::super::theme::display_font(self.c.len(u))
            }
        };
        let dim = Color32::from_rgb(0x7f, 0x8c, 0x9e);
        painter.text(
            inside.left_top() + vec2(pad, pad),
            Align2::LEFT_TOP,
            "BEAT FX",
            font(3.4),
            dim,
        );
        let channel = self
            .state
            .option(Param::BeatFxChannel)
            .map(|i| self.profile.option_label(Param::BeatFxChannel, i));
        self.c.screen_text(
            inside.right_top() + vec2(-pad, pad),
            Align2::RIGHT_TOP,
            channel.as_deref().unwrap_or("CH –"),
            font(3.8),
            hw::LED_WHITE,
        );

        let fx = self
            .state
            .option(Param::BeatFx)
            .map(|i| self.profile.option_label(Param::BeatFx, i));
        let (name, color) = match &fx {
            Some(name) => (name.as_str(), Color32::WHITE),
            None => ("–", dim),
        };
        self.c.screen_text(
            inside.center() - vec2(0.0, self.c.len(3.0)),
            Align2::CENTER_CENTER,
            name,
            font(if name.len() > 10 { 6.0 } else { 8.0 }),
            color,
        );

        let bpm = self
            .state
            .clock_bpm(self.now)
            .map_or_else(|| "--- BPM".to_string(), |b| format!("{b:.1} BPM"));
        self.c.screen_text(
            inside.left_bottom() + vec2(pad, -pad - self.c.len(4.0)),
            Align2::LEFT_BOTTOM,
            &bpm,
            font(3.8),
            hw::LED_WHITE,
        );
        let (state_text, state_color) = match self.state.is_on(Param::BeatFxOn) {
            Some(true) => ("ON", hw::LED_RED),
            Some(false) => ("OFF", dim),
            None => ("", dim),
        };
        self.c.screen_text(
            inside.right_bottom() + vec2(-pad, -pad - self.c.len(4.0)),
            Align2::RIGHT_BOTTOM,
            state_text,
            font(4.0),
            state_color,
        );
        let bar = Rect::from_min_max(
            inside.left_bottom() + vec2(pad, -pad - self.c.len(2.0)),
            inside.right_bottom() + vec2(-pad, -pad),
        );
        self.c.screen_bar(
            bar,
            self.state.level(Param::BeatFxLevel),
            Color32::from_rgb(0x3d, 0xa9, 0xff),
        );
        let screen_tip = format!(
            "Beat FX: {}, on {}, {}. LEVEL/DEPTH {}. The tempo comes from the mixer's MIDI clock.",
            fx.as_deref().unwrap_or("effect not reported yet"),
            channel.as_deref().unwrap_or("channel not reported yet"),
            match self.state.is_on(Param::BeatFxOn) {
                Some(true) => "ON",
                Some(false) => "OFF",
                None => "ON/OFF not reported yet",
            },
            self.state
                .get(Param::BeatFxLevel)
                .map_or("not reported yet".to_string(), |r| format!(
                    "{} of 127",
                    r.value
                )),
        );
        self.hover(inside, "fx-screen", screen_tip);
        self.c.glass(inside);
    }

    /// The Beat FX selector with the effects printed around it.
    fn effect_selector(&self, cx: f32) {
        let names = self.profile.beat_fx;
        if names.is_empty() {
            return;
        }
        // Half the effects run up the left side, half down the right, with a
        // gap at the top as on the DJM-A9 (DELAY at lower left, MOBIUS at lower
        // right).
        let half = names.len().div_ceil(2);
        let angles: Vec<f32> = (0..names.len())
            .map(|i| {
                if i < half {
                    let t = if half > 1 {
                        i as f32 / (half - 1) as f32
                    } else {
                        0.0
                    };
                    (-150.0 + 118.0 * t).to_radians()
                } else {
                    let n = names.len() - half;
                    let t = if n > 1 {
                        (i - half) as f32 / (n - 1) as f32
                    } else {
                        0.0
                    };
                    (32.0 + 118.0 * t).to_radians()
                }
            })
            .collect();
        let labels: Vec<(&str, f32)> = names.iter().zip(&angles).map(|(n, a)| (*n, *a)).collect();
        let param = Param::BeatFx;
        let chosen = self
            .read(param)
            .map(|r| r.value)
            .filter(|v| *v != NO_OPTION)
            .map(usize::from);
        let rect = self
            .c
            .selector(cx, 376.0, 8.5, 15.5, &labels, chosen, 3.0, self.glow(param));
        self.hover(rect, param, self.tip(param));
    }
}
