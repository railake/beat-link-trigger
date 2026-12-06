//! The mixer drawn as an Allen & Heath Xone:96 top panel.
//!
//! Only the channel faders and cross-fader leave over USB MIDI (see the profile);
//! EQ, filter and cue controls are drawn without a position. Landmarks follow the
//! official top-down product view (four main channel strips, dual VCF filters
//! beside the faders, stacked MASTER 1/2 on the right). The real faceplate is
//! silver aluminium — not the black DJM powder coat — so this panel paints a
//! silver plate with dark ink and keeps the painted wells (no photo faceplate
//! yet; the Wikimedia top shot is angled enough that UV would misalign).

use super::super::mixer_controls::{hw, KnobStyle};
use super::panel::{ChannelLabel, Panel, BAND, HEIGHT, T_LABEL, T_SMALL, T_TITLE};
use crate::mixer::Param;
use eframe::egui::epaint::RectShape;
use eframe::egui::{self, Align2, Color32, CornerRadius, TextureHandle};
use std::collections::BTreeSet;

/// Panel size in units (slightly shorter than a DJM — no Beat FX column).
pub const WIDTH: f32 = 520.0;
/// Centre of channel 1 (four main strips; A/B return channels omitted).
const CH1_X: f32 = 95.0;
const PITCH: f32 = 78.0;

/// Dark silk on silver aluminium.
const INK: Color32 = Color32::from_rgb(0x1c, 0x1d, 0x20);
const INK_DIM: Color32 = Color32::from_rgb(0x4a, 0x4c, 0x52);
/// Beaded aluminium fill (product photos of the Xone:96).
const SILVER: Color32 = Color32::from_rgb(0xb4, 0xb6, 0xba);

impl Panel<'_> {
    /// Draw the Xone:96 panel; returns the controls it shows.
    pub(super) fn draw_xone(self, labels: &[ChannelLabel]) -> BTreeSet<Param> {
        let plate = self.c.span(0.0, 0.0, WIDTH, HEIGHT);
        // Chassis + screws via plate(), then cover the black powder coat with
        // silver. Do not use faceplate() — that punches wells for a photo.
        self.c.plate(plate);
        self.xone_silver_over(plate);
        self.xone_labels(labels);
        for ch in 1..=4 {
            self.xone_channel(ch);
        }
        // Dual VCF blocks sit beside the faders on the real unit.
        self.xone_filters(32.0, "FILTER 1");
        self.xone_filters(WIDTH - 32.0, "FILTER 2");
        self.xone_master();
        self.xone_crossfader();
        // ":96" brand lives top-right on the real faceplate.
        self.c.text(WIDTH - 14.0, 28.0, ":96", 14.0, INK, Align2::RIGHT_CENTER);
        self.take_drawn()
    }

    /// Opaque silver aluminium over the black plate fill; wells stay on.
    fn xone_silver_over(&self, plate: eframe::egui::Rect) {
        let corner = CornerRadius::same(self.c.len(4.0).round().clamp(0.0, 255.0) as u8);
        self.c.painter.rect_filled(plate, corner, SILVER);
        let tex = xone_silver_grain(self.c.painter.ctx());
        let tiles = plate.size() * self.c.painter.ctx().pixels_per_point() / 64.0;
        let uv = eframe::egui::Rect::from_min_max(
            eframe::egui::Pos2::ZERO,
            tiles.to_pos2(),
        );
        self.c.painter.add(
            RectShape::filled(plate, corner, Color32::from_white_alpha(22))
                .with_texture(tex.id(), uv),
        );
    }

    fn xone_ink(&self, x: f32, y: f32, text: &str, size: f32, color: Color32) {
        self.c.text(x, y, text, size, color, Align2::CENTER_CENTER);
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
        self.xone_ink(x, 16.0, &format!("{ch}"), T_TITLE, INK);
        // Gain then 4-band EQ — product photos label the top knob GAIN (not TRIM).
        self.xone_ink(x, 34.0, "GAIN", T_SMALL, INK_DIM);
        self.fixed_knob(x, 50.0, 8.0, KnobStyle::Plain, &format!("CH{ch} GAIN"));
        for (y, name) in [
            (88.0, "HI"),
            (122.0, "HI MID"),
            (156.0, "LO MID"),
            (190.0, "LO"),
        ] {
            self.xone_ink(x, y - 13.0, name, T_SMALL, INK_DIM);
            self.fixed_knob(x, y, 8.0, KnobStyle::Ribbed, &format!("CH{ch} {name}"));
        }
        // Filter assign + XF assign are local switches on the real unit.
        self.xone_ink(x, 218.0, "1  OFF  2", 3.2, INK_DIM);
        self.fixed_button(x, 236.0, 36.0, 11.0, "FILTER", &format!("CH{ch} FILTER ASSIGN"));
        self.fixed_button(x, 258.0, 28.0, 14.0, "CUE", &format!("CH{ch} CUE"));
        // Fader — the one control the Xone reports per channel.
        for i in 0..=10 {
            let y = 440.0 - 140.0 * i as f32 / 10.0;
            self.c
                .text(x + 26.0, y, &i.to_string(), 3.0, INK_DIM, Align2::CENTER_CENTER);
        }
        let fader = Param::Fader(ch);
        let value = self.read(fader).map(|r| f32::from(r.value.min(127)) / 127.0);
        let rect = self.c.fader(x, 290.0, 440.0, value, self.glow(fader));
        self.hover(rect, fader, self.tip(fader));
        for (dx, text) in [(-12.0, "X"), (0.0, "/"), (12.0, "Y")] {
            self.xone_ink(x + dx, 462.0, text, T_SMALL, INK_DIM);
        }
        self.fixed_button(x, 480.0, 36.0, 12.0, "X / Y", &format!("CH{ch} CROSSFADER ASSIGN"));
    }

    fn xone_filters(&self, x: f32, title: &str) {
        // Beside the faders (mid panel), matching the top-down product view.
        self.c.frame(x - 26.0, 280.0, x + 26.0, 470.0);
        self.xone_ink(x, 292.0, title, T_LABEL, INK);
        self.fixed_knob(x, 318.0, 7.0, KnobStyle::Plain, &format!("{title} CRUNCH"));
        self.xone_ink(x, 334.0, "CRUNCH", 3.2, INK_DIM);
        self.fixed_knob(x, 360.0, 9.0, KnobStyle::Ribbed, &format!("{title} RES"));
        self.xone_ink(x, 378.0, "RES", T_SMALL, INK_DIM);
        self.fixed_button(x - 14.0, 400.0, 18.0, 12.0, "H", &format!("{title} HPF"));
        self.fixed_button(x, 400.0, 18.0, 12.0, "B", &format!("{title} BPF"));
        self.fixed_button(x + 14.0, 400.0, 18.0, 12.0, "L", &format!("{title} LPF"));
        self.fixed_knob(x, 438.0, 12.0, KnobStyle::Ribbed, &format!("{title} FREQ"));
        self.xone_ink(x, 458.0, "FREQ", T_SMALL, INK_DIM);
    }

    fn xone_master(&self) {
        // Dual masters stack top-right on the real unit; booth below.
        let x = WIDTH - 55.0;
        self.xone_ink(x, 55.0, "MASTER 1", T_SMALL, INK);
        self.fixed_knob(x, 82.0, 13.0, KnobStyle::Ribbed, "MASTER 1 LEVEL");
        self.xone_ink(x, 125.0, "MASTER 2", T_SMALL, INK);
        self.fixed_knob(x, 152.0, 13.0, KnobStyle::Ribbed, "MASTER 2 LEVEL");
        self.xone_ink(x, 200.0, "BOOTH", T_SMALL, INK_DIM);
        self.fixed_knob(x, 225.0, 9.0, KnobStyle::Plain, "BOOTH LEVEL");
    }

    fn xone_crossfader(&self) {
        let center = (CH1_X + CH1_X + 3.0 * PITCH) / 2.0;
        self.xone_ink(center - 70.0, 560.0, "X", T_TITLE, INK);
        self.xone_ink(center + 70.0, 560.0, "Y", T_TITLE, INK);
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

/// Fine aluminium grain for the silver overlay.
fn xone_silver_grain(ctx: &egui::Context) -> TextureHandle {
    let id = egui::Id::new("mixer-xone96-silver-grain");
    if let Some(tex) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return tex;
    }
    let size = 64;
    let mut pixels = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let n = ((x.wrapping_mul(37) ^ y.wrapping_mul(17)) % 7) as i32 - 3;
            let c = (0xb4i32 + n).clamp(0, 255) as u8;
            pixels.push(Color32::from_rgb(c, c.saturating_add(1), c.saturating_add(3)));
        }
    }
    let image = egui::ColorImage {
        size: [size, size],
        pixels,
    };
    let tex = ctx.load_texture(
        "mixer-xone96-silver-grain",
        image,
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
    tex
}
