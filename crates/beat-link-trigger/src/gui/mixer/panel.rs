//! The mixer drawn as a DJM-A9's top panel, with every control where the
//! DJM-A9 operating manual's top-panel drawing puts it. Positions are panel
//! units: the drawing measured at 2.5× (the panel is 615 × 643 units). A mixer
//! with six channels gets two more strips, and the sections to their right move
//! over.
//!
//! The DJM-A9 draws its official product-photo faceplate under the live
//! controls ([`Canvas::faceplate`]); silk already in the photo is skipped so it
//! does not double-print. Other models keep the painted plate.
//!
//! Each control shows what the mixer last reported, and its exact value on
//! hover. Controls the mixer does not send over MIDI are drawn for the look,
//! without a position.

// Painting a control takes its position, size and state.
#![allow(clippy::too_many_arguments)]

use super::super::mixer_controls::{self as mc, hw, Canvas, KnobStyle};
use super::super::theme;
use super::describe;
use crate::mixer::{Knob, LinkReport, MixerState, Param, Profile, Reading};
use eframe::egui::{self, vec2, Align2, Color32, Rect, Sense, TextureHandle, Ui};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::f32::consts::PI;
use std::hash::Hash;
use std::time::Instant;

/// Official DJM-A9 top-panel photo, cropped to the faceplate and scaled to
/// 2× panel units so UV `0..1` lines up with [`WIDTH`] × [`HEIGHT`].
const A9_FACEPLATE_PNG: &[u8] = include_bytes!("../../../resources/mixer/djm-a9-top.png");
/// Official DJM-V10 top-panel photo, cropped to the 6-channel panel aspect
/// ([`width`](6) × [`HEIGHT`]) at 2×.
const V10_FACEPLATE_PNG: &[u8] = include_bytes!("../../../resources/mixer/djm-v10-top.png");
// DJM-900NXS2 faceplate asset kept at resources/mixer/djm-900nxs2-top.png for when
// we have an orthographic top crop that lines up with panel landmarks.

/// The panel's size in units, with four channels.
pub const WIDTH: f32 = 615.0;
pub const HEIGHT: f32 = 643.0;
/// Room above the panel for the labels naming each channel's player.
pub const BAND: f32 = 22.0;
/// Distance between channel strips.
pub const PITCH: f32 = 65.0;
/// Where channel 1's controls are centered.
const CH1_X: f32 = 186.0;

/// Text sizes in units: section titles, control labels, and the small print.
pub const T_TITLE: f32 = 6.0;
pub const T_LABEL: f32 = 5.0;
pub const T_SMALL: f32 = 3.8;
/// The scale printed beside the meters and faders.
const T_SCALE: f32 = 3.0;

/// Who is on a channel, for the label above its strip.
pub struct ChannelLabel {
    pub channel: u8,
    pub title: String,
    pub tooltip: String,
    pub playing: bool,
}

/// One frame's drawing of the panel.
pub struct Panel<'a> {
    pub(super) ui: &'a Ui,
    pub(super) c: Canvas<'a>,
    pub(super) state: &'a MixerState,
    pub(super) profile: &'static Profile,
    pub(super) now: Instant,
    /// How far the sections right of the channels move for a six-channel mixer.
    pub(super) shift: f32,
    /// Whether to point at MIDI ON/OFF (connected, but only the clock arrives).
    pub(super) midi_off: bool,
    pub(super) drawn: RefCell<BTreeSet<Param>>,
}

/// The panel's width in units for a mixer with `channels` channels.
pub fn width(channels: u8) -> f32 {
    WIDTH + (f32::from(channels.max(4)) - 4.0) * PITCH
}

/// The x position of a channel strip's center.
pub fn channel_x(ch: u8) -> f32 {
    CH1_X + (f32::from(ch) - 1.0) * PITCH
}

impl<'a> Panel<'a> {
    pub fn new(
        ui: &'a Ui,
        c: Canvas<'a>,
        state: &'a MixerState,
        profile: &'static Profile,
        now: Instant,
        midi_off: bool,
    ) -> Self {
        let shift = width(profile.channels) - WIDTH;
        Panel {
            ui,
            c,
            state,
            profile,
            now,
            shift,
            midi_off,
            drawn: RefCell::new(BTreeSet::new()),
        }
    }

    /// Draw everything; returns the controls the drawing shows, so the page can
    /// list the rest.
    pub fn draw(self, labels: &[ChannelLabel]) -> BTreeSet<Param> {
        if self.profile.model.starts_with("Xone") {
            return self.draw_xone(labels);
        }
        let w = width(self.profile.channels);
        let plate = self.c.span(0.0, 0.0, w, HEIGHT);
        if let Some(tex) = faceplate_texture(self.c.painter.ctx(), self.profile.model) {
            self.c.faceplate(plate, &tex);
        } else {
            self.c.plate(plate);
        }
        self.channel_labels(labels);
        self.dividers();
        self.usb_section();
        self.mic_column();
        self.utility_column();
        for ch in 1..=self.profile.channels {
            self.channel(ch);
        }
        self.crossfader();
        self.master_column();
        self.multi_io();
        self.beat_fx();
        self.branding();
        self.take_drawn()
    }

    /// True when the official product photo is the plate (silk comes from it).
    pub(super) fn photo_plate(&self) -> bool {
        // NXS2 product shots we have are isometric; stretching them under the
        // orthographic panel misaligns live controls — keep the painted plate.
        matches!(self.profile.model, "DJM-A9" | "DJM-V10")
    }

    /// Faceplate silk that makes the panel read as the real unit at a glance.
    /// Skipped when the product photo already carries the wordmark and model line.
    fn branding(&self) {
        if self.photo_plate() {
            return;
        }
        let w = width(self.profile.channels);
        // Top-left wordmark, as on the A9 (and its cousins that share this panel).
        self.c.text(14.0, 10.0, "Pioneer DJ", T_SMALL, hw::SILK_DIM, Align2::LEFT_CENTER);
        let model = if self.profile.model.starts_with("DJM") {
            format!("PROFESSIONAL MIXER  {}", self.profile.model)
        } else {
            self.profile.model.to_string()
        };
        self.c.text(w - 12.0, HEIGHT - 10.0, &model, T_SMALL, hw::SILK_DIM, Align2::RIGHT_CENTER);
    }

    /// The set of controls this panel drew.
    pub(super) fn take_drawn(self) -> BTreeSet<Param> {
        self.drawn.into_inner()
    }

    // ---- reading values -------------------------------------------------

    /// A control's reading, noting that the drawing shows it.
    pub(super) fn read(&self, param: Param) -> Option<Reading> {
        self.drawn.borrow_mut().insert(param);
        self.state.get(param)
    }

    pub(super) fn glow(&self, param: Param) -> f32 {
        mc::glow(self.state.get(param).map(|r| r.changed), self.now)
    }

    pub(super) fn on(&self, param: Param) -> Option<bool> {
        self.read(param).map(|r| r.value > 0)
    }

    pub(super) fn tip(&self, param: Param) -> String {
        describe(param, self.state.get(param), self.profile)
    }

    pub(super) fn link(&self) -> Option<&LinkReport> {
        self.state.link_report(self.now)
    }

    /// Whether Beat FX is on and applied to `target` (a CH SELECT position).
    pub(super) fn fx_applied_to(&self, target: &str) -> Option<bool> {
        let channel = self
            .state
            .option(Param::BeatFxChannel)
            .map(|i| self.profile.option_label(Param::BeatFxChannel, i));
        match self.state.is_on(Param::BeatFxOn) {
            Some(false) => Some(false),
            Some(true) => channel.map(|c| c == target),
            None => None,
        }
    }

    // ---- drawing controls -----------------------------------------------

    /// Show `text` when the pointer is over `rect`.
    pub(super) fn hover(&self, rect: Rect, key: impl Hash, text: impl Into<egui::WidgetText>) {
        self.ui
            .interact(
                rect,
                self.ui.id().with(("mixer-panel", key)),
                Sense::hover(),
            )
            .on_hover_text(text);
    }

    pub(super) fn label(&self, x: f32, y: f32, text: &str, size: f32) -> Rect {
        if self.photo_plate() {
            return Rect::from_center_size(self.c.pos(x, y), vec2(0.0, 0.0));
        }
        self.c
            .text(x, y, text, size, hw::SILK, Align2::CENTER_CENTER)
    }

    pub(super) fn small(&self, x: f32, y: f32, text: &str) -> Rect {
        if self.photo_plate() {
            return Rect::from_center_size(self.c.pos(x, y), vec2(0.0, 0.0));
        }
        self.c
            .text(x, y, text, T_SMALL, hw::SILK_DIM, Align2::CENTER_CENTER)
    }

    /// A knob showing `param`.
    pub(super) fn knob(
        &self,
        x: f32,
        y: f32,
        r: f32,
        param: Param,
        style: KnobStyle,
        centered: bool,
    ) {
        let value = self
            .read(param)
            .map(|r| f32::from(r.value.min(127)) / 127.0);
        let rect = self
            .c
            .knob(x, y, r, value, style, centered, self.glow(param));
        self.hover(rect, param, self.tip(param));
    }

    /// A button showing `param`, lit in `led` while on.
    pub(super) fn button(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        param: Param,
        led: Color32,
    ) {
        let on = self.on(param);
        let rect = self.c.button(x, y, w, h, label, on, led, self.glow(param));
        self.hover(rect, param, self.tip(param));
    }

    pub(super) fn round_button(
        &self,
        x: f32,
        y: f32,
        r: f32,
        label: &str,
        param: Param,
        led: Color32,
    ) {
        let on = self.on(param);
        let rect = self
            .c
            .round_button(x, y, r, label, on, led, self.glow(param));
        self.hover(rect, param, self.tip(param));
    }

    /// One button of a select-style control: lit while `option` is chosen.
    pub(super) fn option_button(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: &str,
        param: Param,
        option: u16,
        led: Color32,
    ) {
        let chosen = self.read(param).map(|r| r.value == option);
        let glow = if chosen == Some(true) {
            self.glow(param)
        } else {
            0.0
        };
        let rect = self.c.button(x, y, w, h, label, chosen, led, glow);
        let name = self.profile.option_label(param, option);
        let text = match chosen {
            Some(true) => format!("{} is on {name}", param.label()),
            Some(false) => format!(
                "{}: {}",
                param.label(),
                describe(param, self.state.get(param), self.profile)
                    .split(": ")
                    .nth(1)
                    .unwrap_or("")
            ),
            None => self.tip(param),
        };
        self.hover(rect, (param, option), text);
    }

    /// Why a control the mixer does not report is drawn without a position.
    fn unreported(&self, name: &str) -> String {
        format!("{name}: the {} doesn't send this over MIDI (as far as BLT knows), so it is drawn without a position.", self.profile.model)
    }

    /// A knob the mixer does not report.
    pub(super) fn fixed_knob(&self, x: f32, y: f32, r: f32, style: KnobStyle, name: &str) {
        let rect = self.c.knob(x, y, r, None, style, false, 0.0);
        self.hover(rect, name, self.unreported(name));
    }

    /// A button the mixer does not report.
    pub(super) fn fixed_button(&self, x: f32, y: f32, w: f32, h: f32, label: &str, name: &str) {
        let rect = self
            .c
            .button(x, y, w, h, label, Some(false), hw::LED_WHITE, 0.0);
        self.hover(rect, name, self.unreported(name));
    }

    /// A slide switch showing `param` as one of `positions` stops.
    pub(super) fn switch(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        param: Param,
        positions: usize,
        vertical: bool,
    ) {
        let position = self.read(param).map(|r| {
            if positions == 2 {
                usize::from(r.value >= 64)
            } else {
                mc::three_way_position(r.value)
            }
        });
        let rect = self
            .c
            .slide_switch(x, y, w, h, positions, position, vertical, self.glow(param));
        self.hover(rect, param, self.tip(param));
    }

    /// The BEAT FX indicator under a channel's cue buttons.
    pub(super) fn fx_indicator(&self, x: f32, y: f32, target: &str) {
        self.read(Param::BeatFxOn);
        let rect = self
            .c
            .indicator(x, y, 6.0, 2.6, self.fx_applied_to(target), hw::LED_RED);
        self.c.text(
            x + 4.5,
            y,
            "BEAT FX",
            T_SMALL,
            hw::SILK_DIM,
            Align2::LEFT_CENTER,
        );
        let text = match self.fx_applied_to(target) {
            Some(true) => format!("Beat FX is on and applied to {target}"),
            Some(false) => format!("Beat FX is not applied to {target}"),
            None => "Lights when Beat FX is on and applied here. Unknown until the mixer reports BEAT FX ON/OFF and CH SELECT.".to_string(),
        };
        self.hover(rect.expand(self.c.len(2.0)), ("fx-indicator", target), text);
    }

    // ---- layout ----------------------------------------------------------

    /// Paper labels above each strip naming the player on that channel.
    fn channel_labels(&self, labels: &[ChannelLabel]) {
        for label in labels {
            let x = channel_x(label.channel);
            let tape = self.c.span(x - 30.0, -BAND + 3.0, x + 30.0, -4.0);
            let painter = self.c.painter;
            self.c.tape(tape);
            let tile = Rect::from_min_size(
                tape.min + vec2(self.c.len(1.6), self.c.len(1.6)),
                vec2(tape.height(), tape.height()) - vec2(self.c.len(3.2), self.c.len(3.2)),
            );
            painter.rect_filled(
                tile,
                egui::CornerRadius::same(2),
                theme::deck_color(label.channel).gamma_multiply(if label.playing {
                    1.0
                } else {
                    0.55
                }),
            );
            painter.text(
                tile.center(),
                Align2::CENTER_CENTER,
                label.channel.to_string(),
                theme::display_font(self.c.len(4.6)),
                Color32::BLACK,
            );
            let text_left = tile.right() + self.c.len(2.0);
            let width = tape.right() - text_left - self.c.len(1.5);
            let mut job = egui::text::LayoutJob::single_section(
                label.title.clone(),
                egui::TextFormat::simple(
                    theme::display_font(self.c.len(4.3)),
                    Color32::from_rgb(0x1d, 0x1d, 0x1f),
                ),
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(width);
            let galley = painter.layout_job(job);
            let at = egui::pos2(text_left, tape.center().y - galley.size().y / 2.0);
            painter.galley(at, galley, Color32::BLACK);
            self.hover(
                tape,
                ("channel-label", label.channel),
                label.tooltip.clone(),
            );
        }
    }

    /// The printed lines between the panel's columns.
    fn dividers(&self) {
        if self.photo_plate() {
            return;
        }
        let s = self.shift;
        for x in [73.0, 147.0, 419.0 + s, 485.0 + s] {
            self.c.line((x, 86.0), (x, 632.0), hw::LINE);
        }
        let right = channel_x(self.profile.channels) + 32.0;
        for y in [283.0, 352.0, 408.0] {
            self.c.line((152.0, y), (right, y), hw::LINE);
        }
        for ch in 1..self.profile.channels {
            let x = channel_x(ch) + PITCH / 2.0;
            self.c.line((x, 283.0), (x, 525.0), hw::LINE);
        }
    }

    /// One channel strip: input selector, meter, trim, EQ, color, cue, fader,
    /// crossfader assign.
    fn channel(&self, ch: u8) {
        let x = channel_x(ch);
        let accent = theme::deck_color(ch);
        self.input_selector(ch, x);

        // The channel number, red while the channel is on the air. On the photo
        // plate the printed number is already there — only redraw when on-air.
        let on_air = self
            .link()
            .and_then(|l| l.on_air.get(usize::from(ch - 1)).copied());
        let number = if !self.photo_plate() || on_air == Some(true) {
            let color = if on_air == Some(true) {
                hw::LED_RED
            } else {
                hw::SILK
            };
            self.c.text(
                x - 19.0,
                86.0,
                &ch.to_string(),
                11.0,
                color,
                Align2::CENTER_CENTER,
            )
        } else {
            self.c.rect(x - 19.0, 86.0, 14.0, 14.0)
        };
        self.hover(
            number,
            ("on-air", ch),
            match on_air {
                Some(true) => format!("CH{ch} is on the air (from the mixer's DJ Link report)"),
                Some(false) => format!("CH{ch} is off the air (from the mixer's DJ Link report)"),
                None => {
                    "On the air is shown in red once the mixer reports it over DJ Link".to_string()
                }
            },
        );

        self.channel_meter(ch, x);
        self.strip_knobs(ch, x, accent);

        // Cue buttons, as many as the mixer has headphone outputs.
        if self.profile.cue_b {
            self.small(x - 13.0, 363.0, "A");
            self.small(x + 16.0, 363.0, "B");
            self.button(
                x - 13.0,
                372.5,
                24.0,
                12.5,
                "CUE",
                Param::CueA(ch),
                hw::LED_ORANGE,
            );
            self.button(
                x + 16.0,
                372.5,
                24.0,
                12.5,
                "CUE",
                Param::CueB(ch),
                hw::LED_BLUE,
            );
        } else {
            self.button(x, 372.5, 28.0, 12.5, "CUE", Param::CueA(ch), hw::LED_ORANGE);
        }
        self.fx_indicator(x - 13.0, 395.0, &format!("CH{ch}"));

        // Fader with its printed scale (photo plate already has the numerals).
        if !self.photo_plate() {
            for i in 0..=10 {
                let y = 507.0 - 67.0 * i as f32 / 10.0;
                self.c.text(
                    x + 31.0,
                    y,
                    &i.to_string(),
                    T_SCALE,
                    hw::SILK_DIM,
                    Align2::CENTER_CENTER,
                );
            }
        }
        let fader = Param::Fader(ch);
        let value = self
            .read(fader)
            .map(|r| f32::from(r.value.min(127)) / 127.0);
        let rect = self.c.fader(x, 440.0, 507.0, value, self.glow(fader));
        self.hover(rect, fader, self.tip(fader));

        // Crossfader assign.
        for (dx, text) in [(-10.0, "A"), (0.0, "THRU"), (10.0, "B")] {
            self.small(x + dx, 539.0, text);
        }
        self.switch(x, 552.0, 24.0, 11.0, Param::CrossfaderAssign(ch), 3, false);
    }

    /// The input selector at the top of a strip.
    fn input_selector(&self, ch: u8, x: f32) {
        let param = Param::Input(ch);
        let inputs = self.profile.inputs;
        if inputs.is_empty() {
            return;
        }
        // On the DJM-A9 the positions run, clockwise from lower left: Bluetooth,
        // USB A, USB B, DIGITAL, LINE, PHONO, RETURN, USB.
        let a9_order: [(&str, &str, f32); 8] = [
            ("BLUETOOTH", "BT", -120.0),
            ("USB A", "A", -90.0),
            ("USB B", "B", -60.0),
            ("DIGITAL", "DIGITAL", -30.0),
            ("LINE", "LINE", 0.0),
            ("PHONO", "PHONO", 30.0),
            ("RETURN", "RETURN", 60.0),
            ("USB", "USB", 90.0),
        ];
        let positions: Vec<(usize, &str, f32)> =
            if a9_order.iter().all(|(name, _, _)| inputs.contains(name)) {
                a9_order
                    .iter()
                    .filter_map(|(name, short, deg)| {
                        inputs
                            .iter()
                            .position(|i| i == name)
                            .map(|index| (index, *short, deg.to_radians()))
                    })
                    .collect()
            } else {
                let angles = mc::spread_angles(inputs.len(), 2.0 * PI / 3.0);
                inputs
                    .iter()
                    .enumerate()
                    .map(|(i, name)| (i, *name, angles[i]))
                    .collect()
            };
        let chosen_index = self.read(param).map(|r| usize::from(r.value));
        let chosen = chosen_index.and_then(|c| positions.iter().position(|(i, _, _)| *i == c));
        let labels: Vec<(&str, f32)> = positions
            .iter()
            .map(|(_, short, angle)| (*short, *angle))
            .collect();
        let rect = self.c.selector(
            x,
            60.0,
            6.0,
            9.5,
            &labels,
            chosen,
            T_SCALE + 0.3,
            self.glow(param),
        );
        self.hover(rect, param, self.tip(param));
    }

    /// The level meter left of a strip. DJMs don't send their meters; a DJM-A9
    /// does report over DJ Link whether audio is arriving, which lights the
    /// bottom LED.
    fn channel_meter(&self, ch: u8, x: f32) {
        let signal = self
            .link()
            .and_then(|l| l.signal)
            .and_then(|s| s.get(usize::from(ch - 1)).copied());
        let rect = self.c.meter(
            x - 31.5,
            90.0,
            240.0,
            3.4,
            15,
            usize::from(signal == Some(true)),
        );
        if !self.photo_plate() {
            for k in 0..15 {
                let db = -30 + 3 * k;
                self.c.text(
                    x - 26.5,
                    240.0 - 10.0 * k as f32 - 4.0,
                    &db.to_string(),
                    T_SCALE,
                    hw::SILK_DIM,
                    Align2::LEFT_CENTER,
                );
            }
            self.c.text(
                x - 26.5,
                246.0,
                "dB",
                T_SCALE,
                hw::SILK_DIM,
                Align2::LEFT_CENTER,
            );
        }
        let text = match signal {
            Some(true) => format!("CH{ch}: audio is arriving (from the mixer's DJ Link report). The mixer doesn't send its meter levels."),
            Some(false) => format!("CH{ch}: no audio arriving (from the mixer's DJ Link report). The mixer doesn't send its meter levels."),
            None => format!("CH{ch} level: the mixer doesn't send its meters. A DJM-A9 reports over DJ Link whether audio is arriving, which lights the bottom LED."),
        };
        self.hover(rect, ("meter", ch), text);
    }

    /// The strip's knobs: small ones evenly spaced, then the big Color (or
    /// Filter) knob.
    fn strip_knobs(&self, ch: u8, x: f32, _accent: Color32) {
        let strip = self.profile.strip;
        let (small, big) = match strip.split_last() {
            Some((last, rest)) if matches!(last, Knob::Color | Knob::Filter) => (rest, Some(*last)),
            _ => (strip, None),
        };
        let (top, bottom) = (103.0, 248.0);
        let step = if small.len() > 1 {
            (bottom - top) / (small.len() - 1) as f32
        } else {
            0.0
        };
        let eq_radius = if small.len() > 4 {
            (step * 0.36).min(10.5)
        } else {
            10.5
        };
        for (i, knob) in small.iter().enumerate() {
            let y = top + step * i as f32;
            let param = Param::Knob(ch, *knob);
            match knob {
                Knob::Trim => {
                    self.label(x + 2.0, 86.0, "TRIM", T_LABEL);
                    self.knob(x, y, 7.5, param, KnobStyle::Plain, false);
                    self.small(x - 8.0, y + 14.0, "−∞");
                    self.small(x + 8.0, y + 14.0, "+9");
                }
                _ => {
                    self.label(x, y - eq_radius - 5.5, knob.label(), T_LABEL);
                    self.knob(x, y, eq_radius, param, KnobStyle::Ribbed, knob.centered());
                    if knob.is_eq() {
                        self.small(x - 9.5, y + eq_radius + 5.5, "−26/−∞");
                        self.small(x + 10.0, y + eq_radius + 5.5, "+6");
                    }
                }
            }
        }
        if small.iter().any(|k| k.is_eq()) && !self.photo_plate() {
            self.c.text(
                x - 19.0,
                top + step - eq_radius - 5.5,
                "EQ/ISO",
                T_SMALL,
                hw::SILK_DIM,
                Align2::CENTER_CENTER,
            );
        }
        if let Some(knob) = big {
            self.label(x, 290.0, knob.label(), T_LABEL);
            // COLOR LOCK is an A9 feature; the 900NXS2 and V10 omit it.
            // On the A9 photo plate the molded LOCK badge is already in the PNG.
            if matches!(knob, Knob::Color)
                && self.profile.model == "DJM-A9"
                && !self.photo_plate()
            {
                let tag = self.c.rect(x, 296.5, 9.0, 2.8);
                let r = egui::CornerRadius::same(1);
                self.c.painter.add(
                    egui::epaint::RectShape::filled(
                        tag.translate(egui::vec2(0.0, 0.6)),
                        r,
                        egui::Color32::from_black_alpha(120),
                    )
                    .with_blur_width(1.2),
                );
                self.c.painter.rect_filled(tag, r, hw::SILK_DIM);
                self.c.painter.rect_filled(
                    tag.shrink2(egui::vec2(0.4, 0.35)),
                    r,
                    egui::Color32::from_rgb(0xc8, 0xca, 0xcf),
                );
                self.c
                    .text_at(tag.center(), "LOCK", 2.2, hw::PANEL, Align2::CENTER_CENTER);
            }
            self.knob(
                x,
                316.0,
                13.0,
                Param::Knob(ch, knob),
                KnobStyle::Ribbed,
                true,
            );
            self.small(x - 14.0, 335.5, "LOW");
            self.small(x + 14.0, 335.5, "HI");
        }
    }

    /// CROSSFADER ASSIGN legend and the crossfader.
    fn crossfader(&self) {
        let center = (channel_x(1) + channel_x(self.profile.channels)) / 2.0;
        let left = channel_x(1) - 28.0;
        let right = channel_x(self.profile.channels) + 28.0;
        self.label(center, 574.0, "CROSSFADER ASSIGN", T_SMALL);
        if !self.photo_plate() {
            self.c.line((left, 574.0), (center - 24.0, 574.0), hw::LINE);
            self.c
                .line((center + 24.0, 574.0), (right, 574.0), hw::LINE);
            self.c.line((left, 570.0), (left, 574.0), hw::LINE);
            self.c.line((right, 570.0), (right, 574.0), hw::LINE);
        }
        self.label(center - 50.0, 609.0, "A", T_TITLE);
        self.label(center + 50.0, 609.0, "B", T_TITLE);
        let param = Param::Crossfader;
        let value = self
            .read(param)
            .map(|r| f32::from(r.value.min(127)) / 127.0);
        let rect = self
            .c
            .crossfader(center - 36.0, center + 36.0, 609.0, value, self.glow(param));
        self.hover(rect, param, self.tip(param));
    }
}

/// Decode and cache a product-photo faceplate for `model`, if we ship one.
fn faceplate_texture(ctx: &egui::Context, model: &str) -> Option<TextureHandle> {
    let (id_salt, bytes, name) = match model {
        "DJM-A9" => (
            "mixer-djm-a9-faceplate",
            A9_FACEPLATE_PNG,
            "DJM-A9 faceplate PNG",
        ),
        "DJM-V10" => (
            "mixer-djm-v10-faceplate",
            V10_FACEPLATE_PNG,
            "DJM-V10 faceplate PNG",
        ),
        _ => return None,
    };
    let id = egui::Id::new(id_salt);
    if let Some(tex) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return Some(tex);
    }
    let rgba = image::load_from_memory(bytes).expect(name).to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
    let tex = ctx.load_texture(id_salt, color, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    Some(tex)
}
