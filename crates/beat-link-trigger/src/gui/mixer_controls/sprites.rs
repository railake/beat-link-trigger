//! Mixer parts shaded per pixel: knobs, fader caps, rubber buttons, lenses,
//! jacks and screws, lit by one light above and to the left of the panel, each
//! with the soft shadow it casts on the panel. A part is shaded once for the
//! size it is drawn at (rounded up to a small step, so resizing the window
//! re-shades only now and then) and kept as a texture; a frame only places
//! images.
//!
//! Each part is a height field: its slope gives the surface normal, and every
//! pixel gets the room's ambient light, diffuse and specular light from the key
//! light, and a sheen at grazing angles, in linear light. A pixel averages
//! several samples, so ribs and edges stay smooth at any size.

use eframe::egui::{
    ecolor::{gamma_u8_from_linear_f32, linear_f32_from_gamma_u8},
    vec2, Color32, ColorImage, Context, Id, Painter, Rect, TextureHandle, TextureOptions,
    TextureWrapMode,
};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// A part of the panel that is shaded as a sprite.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Part {
    /// A knob, with a ribbed rubber skirt (EQ, parameters) or a smooth one with
    /// a fine knurl (trim, mic, booth, headphones, selectors).
    Knob { ribbed: bool },
    /// A fader cap. A vertical one is long from top to bottom (the crossfader's).
    Cap { vertical: bool },
    /// A rubber button with rounded corners, glowing `led` when lit.
    Button { led: [u8; 3], lit: bool },
    /// A round button: a domed lens in a black bezel, glowing `led` when lit.
    Lens { led: [u8; 3], lit: bool },
    /// A jack socket's nut.
    Jack,
    /// A panel screw.
    Screw,
}

impl Part {
    /// How far the sprite reaches beyond the part (for its shadow), as a
    /// fraction of the part's shorter side.
    fn margin(self) -> f32 {
        match self {
            Part::Knob { .. } => 0.38,
            Part::Cap { .. } => 1.1,
            Part::Button { .. } => 0.55,
            Part::Lens { .. } => 0.30,
            Part::Jack => 0.10,
            Part::Screw => 0.22,
        }
    }
}

type Key = (Part, u16, u16);

#[derive(Default)]
struct Store {
    /// Each size shaded, with the pass it was last drawn in.
    parts: HashMap<Key, (TextureHandle, u64)>,
    /// Sizes being shaded in the background.
    pending: HashSet<Key>,
    grain: Option<TextureHandle>,
    lighting: Option<TextureHandle>,
    pixels: Option<TextureHandle>,
}

impl Store {
    fn insert(&mut self, key: Key, texture: TextureHandle, pass: u64) {
        if self.parts.len() >= MAX_SPRITES {
            self.parts
                .retain(|_, (_, used)| pass.saturating_sub(*used) < FORGET_AFTER);
        }
        self.parts.insert(key, (texture, pass));
    }
}

/// The sprites shaded so far, shared by every frame through the context.
#[derive(Clone, Default)]
pub struct Sprites(Arc<Mutex<Store>>);

/// More sizes than this means the window has been resized a lot; then the
/// sizes not drawn in the last [`FORGET_AFTER`] passes are dropped.
const MAX_SPRITES: usize = 300;
const FORGET_AFTER: u64 = 120;

impl Sprites {
    pub fn of(ctx: &Context) -> Self {
        ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Sprites>(Id::new("mixer-sprites"))
                .clone()
        })
    }

    /// Paint `part` filling `body` (its shadow reaches beyond).
    pub fn paint(&self, painter: &Painter, part: Part, body: Rect) {
        let ctx = painter.ctx();
        let ppp = ctx.pixels_per_point();
        let ((_, w, h), texture) = self.get(
            ctx,
            (
                part,
                bucket(body.width() * ppp),
                bucket(body.height() * ppp),
            ),
        );
        let margin = (part.margin() * f32::from(w.min(h))).ceil();
        let scale = vec2(body.width() / f32::from(w), body.height() / f32::from(h));
        let rect = Rect::from_min_max(
            body.min - vec2(margin, margin) * scale,
            body.max + vec2(margin, margin) * scale,
        );
        painter.image(
            texture.id(),
            rect,
            Rect::from_min_max([0.0, 0.0].into(), [1.0, 1.0].into()),
            Color32::WHITE,
        );
    }

    /// The texture for `key`. A new size of a part already shaded at another
    /// size is shaded in the background (shading takes a few milliseconds, too
    /// long to do for every part each time a resized window crosses a step),
    /// and meanwhile the nearest size is stretched to fit. A part's first size
    /// is shaded at once.
    fn get(&self, ctx: &Context, key: Key) -> (Key, TextureHandle) {
        let pass = ctx.cumulative_pass_nr();
        let mut store = self.0.lock();
        if let Some((texture, used)) = store.parts.get_mut(&key) {
            *used = pass;
            return (key, texture.clone());
        }
        let distance = |k: &Key| {
            (i32::from(k.1) - i32::from(key.1)).abs() + (i32::from(k.2) - i32::from(key.2)).abs()
        };
        let nearest = store
            .parts
            .iter_mut()
            .filter(|(k, _)| k.0 == key.0)
            .min_by_key(|(k, _)| distance(k))
            .map(|(k, (texture, used))| {
                *used = pass;
                (*k, texture.clone())
            });
        if let Some(stand_in) = nearest {
            if store.pending.insert(key) {
                let (sprites, ctx) = (self.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let texture = upload(&ctx, key);
                    let mut store = sprites.0.lock();
                    store.pending.remove(&key);
                    store.insert(key, texture, ctx.cumulative_pass_nr());
                    drop(store);
                    ctx.request_repaint();
                });
            }
            return stand_in;
        }
        drop(store);
        let texture = upload(ctx, key);
        self.0.lock().insert(key, texture.clone(), pass);
        (key, texture)
    }

    /// The panel's grain: a tile of fine light and dark specks over a faint
    /// mottle, as on powder-coated metal, one speck per pixel. It repeats.
    pub fn grain(&self, ctx: &Context) -> TextureHandle {
        if let Some(t) = &self.0.lock().grain {
            return t.clone();
        }
        let size = GRAIN_TILE;
        let cells = size as i32 / 24;
        let mut pixels = Vec::with_capacity(size * size);
        for y in 0..size {
            for x in 0..size {
                let fine = hash(x as i32, y as i32, 7) * 2.0 - 1.0;
                let mottle = value_noise(x as f32 / 24.0, y as f32 / 24.0, 3, cells) * 2.0 - 1.0;
                let n = (0.85 * fine + 0.15 * mottle).clamp(-1.0, 1.0);
                pixels.push(signed_light(n.abs().powf(1.3) * 0.055 * n.signum()));
            }
        }
        let image = ColorImage {
            size: [size, size],
            pixels,
        };
        let options = TextureOptions {
            wrap_mode: TextureWrapMode::Repeat,
            ..TextureOptions::LINEAR
        };
        let texture = ctx.load_texture("mixer-grain", image, options);
        self.0.lock().grain = Some(texture.clone());
        texture
    }

    /// How the room's light falls across the panel, to stretch over it: a
    /// soft pool from the lamp above the back of the mixer, falling off toward
    /// the front and the sides.
    pub fn lighting(&self, ctx: &Context) -> TextureHandle {
        if let Some(t) = &self.0.lock().lighting {
            return t.clone();
        }
        let size = 64;
        let mut pixels = Vec::with_capacity(size * size);
        for y in 0..size {
            for x in 0..size {
                let (u, v) = (
                    (x as f32 + 0.5) / size as f32,
                    (y as f32 + 0.5) / size as f32,
                );
                let pool = 0.075 * (-((u - 0.40).powi(2) / 0.16 + (v - 0.22).powi(2) / 0.10)).exp();
                let front = -0.11 * v.powf(1.6);
                let edge = -0.10 * ((u - 0.5).abs().max((v - 0.5).abs()) * 2.0).powi(8);
                pixels.push(signed_light(pool + front + edge));
            }
        }
        let image = ColorImage {
            size: [size, size],
            pixels,
        };
        let texture = ctx.load_texture("mixer-lighting", image, TextureOptions::LINEAR);
        self.0.lock().lighting = Some(texture.clone());
        texture
    }
}

impl Sprites {
    /// An LCD's pixel grid: a dark line between rows and columns of
    /// [`PIXEL_TILE`] device pixels, to repeat over a screen.
    pub fn pixel_grid(&self, ctx: &Context) -> TextureHandle {
        if let Some(t) = &self.0.lock().pixels {
            return t.clone();
        }
        let size = PIXEL_TILE;
        let pixels = (0..size * size)
            .map(|i| {
                let (x, y) = (i % size, i / size);
                match (x == size - 1, y == size - 1) {
                    (true, true) => Color32::from_black_alpha(110),
                    (true, false) | (false, true) => Color32::from_black_alpha(70),
                    _ => Color32::TRANSPARENT,
                }
            })
            .collect();
        let image = ColorImage {
            size: [size, size],
            pixels,
        };
        let options = TextureOptions {
            wrap_mode: TextureWrapMode::Repeat,
            ..TextureOptions::NEAREST
        };
        let texture = ctx.load_texture("mixer-lcd-pixels", image, options);
        self.0.lock().pixels = Some(texture.clone());
        texture
    }
}

/// The LCD pixel grid's pitch in device pixels.
pub const PIXEL_TILE: usize = 3;

/// A premultiplied overlay that lightens by `n` when positive and darkens
/// when negative.
fn signed_light(n: f32) -> Color32 {
    let a = (n.abs() * 255.0).round().clamp(0.0, 255.0) as u8;
    if n > 0.0 {
        Color32::from_rgba_premultiplied(a, a, a, a)
    } else {
        Color32::from_rgba_premultiplied(0, 0, 0, a)
    }
}

/// The grain tile's size in pixels.
pub const GRAIN_TILE: usize = 144;

/// A size in pixels, rounded up to a step: whole pixels while small, then
/// steps of 1/24 octave (about 3%).
fn bucket(px: f32) -> u16 {
    let px = px.max(3.0);
    if px <= 40.0 {
        px.ceil() as u16
    } else {
        const STEPS: f32 = 24.0;
        2f32.powf((px.log2() * STEPS).ceil() / STEPS)
            .ceil()
            .min(4096.0) as u16
    }
}

/// Shade `key` and hand it to the GPU.
fn upload(ctx: &Context, key: Key) -> TextureHandle {
    let (part, w, h) = key;
    ctx.load_texture(
        format!("mixer-{part:?}-{w}x{h}"),
        render(part, w, h),
        TextureOptions::LINEAR,
    )
}

// ---- shading ------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct V3 {
    x: f32,
    y: f32,
    z: f32,
}

impl V3 {
    const fn new(x: f32, y: f32, z: f32) -> Self {
        V3 { x, y, z }
    }

    fn dot(self, o: V3) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    fn normalized(self) -> V3 {
        let l = self.dot(self).sqrt();
        if l > 0.0 {
            V3::new(self.x / l, self.y / l, self.z / l)
        } else {
            V3::new(0.0, 0.0, 1.0)
        }
    }
}

/// The normal of a surface sloping down by `sx` to the right and `sy` toward
/// the bottom of the screen (x right, y down, z toward the viewer).
fn normal(sx: f32, sy: f32) -> V3 {
    V3::new(sx, sy, 1.0).normalized()
}

/// The key light, up and to the left and about 33° above the panel, and the
/// half vector toward the viewer. Low enough that flat tops stay matte black
/// and only edges and bevels facing it catch a highlight.
fn light() -> (V3, V3) {
    let l = V3::new(-0.40, -0.74, 0.54).normalized();
    let h = V3::new(l.x, l.y, l.z + 1.0).normalized();
    (l, h)
}

const KEY: f32 = 1.6;
const AMBIENT: f32 = 0.34;

#[derive(Debug, Clone, Copy)]
struct Mat {
    /// Linear reflectance.
    albedo: [f32; 3],
    spec: f32,
    shine: f32,
    /// Light picked up at grazing angles (soft rubber and satin plastics).
    sheen: f32,
}

const fn grey(albedo: f32, spec: f32, shine: f32, sheen: f32) -> Mat {
    Mat {
        albedo: [albedo, albedo, albedo],
        spec,
        shine,
        sheen,
    }
}

/// Black knob tops: soft-touch, a faint broad highlight.
const KNOB_TOP: Mat = grey(0.016, 0.10, 30.0, 0.035);
/// The chamfer around a knob's top, which catches the light.
const KNOB_BEVEL: Mat = grey(0.026, 0.45, 40.0, 0.06);
/// Ribbed rubber skirts.
const KNOB_SKIRT: Mat = grey(0.015, 0.10, 16.0, 0.045);
/// Fader caps: satin black plastic.
const CAP_PLASTIC: Mat = grey(0.013, 0.28, 34.0, 0.05);
/// The white index line printed on a fader cap.
const CAP_PAINT: Mat = grey(0.60, 0.15, 34.0, 0.0);
/// Button and lens bezels.
const BEZEL: Mat = grey(0.018, 0.34, 30.0, 0.05);
/// Nickel-plated jack nuts.
const NICKEL: Mat = Mat {
    albedo: [0.42, 0.42, 0.44],
    spec: 0.85,
    shine: 22.0,
    sheen: 0.12,
};
/// Black plastic inside a jack.
const JACK_PLASTIC: Mat = grey(0.012, 0.18, 18.0, 0.02);
/// Black-oxide screw heads.
const SCREW: Mat = grey(0.030, 0.65, 42.0, 0.08);

/// One sample of a part.
#[derive(Debug, Clone, Copy)]
struct Sample {
    /// How much of the sample the part covers (0–1).
    cover: f32,
    normal: V3,
    mat: Mat,
    /// Ambient occlusion: 1 in the open, less in grooves and holes.
    ao: f32,
    /// Light the part gives off (a lit diffuser), linear.
    emit: [f32; 3],
    /// How dark the part's shadow makes the panel here (0–1).
    shadow: f32,
}

impl Sample {
    fn shadow_only(shadow: f32) -> Self {
        Sample {
            cover: 0.0,
            normal: V3::new(0.0, 0.0, 1.0),
            mat: KNOB_TOP,
            ao: 1.0,
            emit: [0.0; 3],
            shadow,
        }
    }
}

fn shade(s: &Sample, (l, h): (V3, V3), speck: f32) -> [f32; 3] {
    let n = s.normal;
    let ndl = n.dot(l).max(0.0);
    let ndh = n.dot(h).max(0.0);
    let ambient = AMBIENT * s.ao * (0.55 + 0.45 * n.z);
    let lit = ambient + KEY * ndl * s.ao.sqrt();
    let spec = s.mat.spec * ndh.powf(s.mat.shine) * KEY * s.ao;
    let sheen = s.mat.sheen * (1.0 - n.z.clamp(0.0, 1.0)).powi(2) * s.ao;
    let mut rgb = [0.0; 3];
    for (i, c) in rgb.iter_mut().enumerate() {
        *c = s.mat.albedo[i] * speck * lit + spec + sheen + s.emit[i];
    }
    expose(rgb)
}

/// Light past full brightness burns toward white, as an LED does on camera.
fn expose(rgb: [f32; 3]) -> [f32; 3] {
    let m = rgb[0].max(rgb[1]).max(rgb[2]);
    if m <= 1.0 {
        return rgb;
    }
    let over = ((m - 1.0) * 0.5).min(0.6);
    rgb.map(|c| (c / m) * (1.0 - over) + over)
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0x00ff_ffff) as f32 / 16_777_216.0
}

/// Smooth noise from hashed lattice points, tiling every `period` cells.
fn value_noise(x: f32, y: f32, seed: u32, period: i32) -> f32 {
    let (xi, yi) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - xi as f32, y - yi as f32);
    let (sx, sy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let p = period.max(1);
    let at = |i: i32, j: i32| hash(i.rem_euclid(p), j.rem_euclid(p), seed);
    lerp(
        lerp(at(xi, yi), at(xi + 1, yi), sx),
        lerp(at(xi, yi + 1), at(xi + 1, yi + 1), sx),
        sy,
    )
}

fn linear(c: [u8; 3]) -> [f32; 3] {
    c.map(linear_f32_from_gamma_u8)
}

/// An LED's color seen through a diffuser: deeper than the printed color.
fn saturated(led: [f32; 3]) -> [f32; 3] {
    led.map(|c| c.powf(1.35))
}

/// Shade `part` as a `w` × `h` pixel body with its margin around it.
fn render(part: Part, w: u16, h: u16) -> ColorImage {
    let (bw, bh) = (f32::from(w), f32::from(h));
    let margin = (part.margin() * bw.min(bh)).ceil();
    let (iw, ih) = ((bw + 2.0 * margin) as usize, (bh + 2.0 * margin) as usize);
    let sub = if bw.min(bh) < 48.0 { 3 } else { 2 };
    let lights = light();
    let mut pixels = Vec::with_capacity(iw * ih);
    for py in 0..ih {
        for px in 0..iw {
            let (mut rgb, mut cover, mut shadow) = ([0.0f32; 3], 0.0f32, 0.0f32);
            let speck = 0.9 + 0.2 * hash(px as i32, py as i32, 11);
            for sy in 0..sub {
                for sx in 0..sub {
                    let x = px as f32 + (sx as f32 + 0.5) / sub as f32 - iw as f32 / 2.0;
                    let y = py as f32 + (sy as f32 + 0.5) / sub as f32 - ih as f32 / 2.0;
                    let s = sample(part, x, y, bw / 2.0, bh / 2.0);
                    if s.cover > 0.0 {
                        let c = shade(&s, lights, speck);
                        for i in 0..3 {
                            rgb[i] += c[i] * s.cover;
                        }
                    }
                    cover += s.cover;
                    shadow += s.shadow * (1.0 - s.cover);
                }
            }
            let n = (sub * sub) as f32;
            let alpha = ((cover + shadow) / n).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                pixels.push(Color32::TRANSPARENT);
                continue;
            }
            // Average color over what is opaque here: the part, or black shadow.
            let c = rgb.map(|v| gamma_u8_from_linear_f32(v / n / alpha));
            pixels.push(Color32::from_rgba_unmultiplied(
                c[0],
                c[1],
                c[2],
                (alpha * 255.0).round() as u8,
            ));
        }
    }
    ColorImage {
        size: [iw, ih],
        pixels,
    }
}

/// One sample of `part` at (`x`, `y`) pixels from its center; the body is
/// `hw` × `hh` pixels each side of the center.
fn sample(part: Part, x: f32, y: f32, hw: f32, hh: f32) -> Sample {
    match part {
        Part::Knob { ribbed } => knob(x, y, hw.min(hh), ribbed),
        Part::Cap { vertical } => {
            if vertical {
                cap(y, x, hh, hw, true)
            } else {
                cap(x, y, hw, hh, false)
            }
        }
        Part::Button { led, lit } => button(x, y, hw, hh, saturated(linear(led)), lit),
        Part::Lens { led, lit } => lens(x, y, hw.min(hh), saturated(linear(led)), lit),
        Part::Jack => jack(x, y, hw.min(hh)),
        Part::Screw => screw(x, y, hw.min(hh)),
    }
}

/// A round part's contact shadow and its softer shadow cast down and right.
/// Distances are in units of the part's radius.
fn round_shadow(
    x: f32,
    y: f32,
    r: f32,
    drop: f32,
    offset: (f32, f32),
    blur: (f32, f32),
    contact: f32,
) -> f32 {
    let d = ((x - offset.0).powi(2) + (y - offset.1).powi(2)).sqrt();
    let cast = drop * (1.0 - smoothstep(blur.0, blur.1, d));
    // Contact shadow hugs the silhouette more tightly than the soft cast.
    let near = contact * (1.0 - smoothstep(0.96, 1.14, r));
    1.0 - (1.0 - cast) * (1.0 - near)
}

/// A knob of radius `radius` pixels: a softly domed top, a chamfer that
/// catches the light, and a skirt, ribbed or finely knurled.
fn knob(x: f32, y: f32, radius: f32, ribbed: bool) -> Sample {
    let (u, v) = (x / radius, y / radius);
    let r = (u * u + v * v).sqrt();
    let shadow = round_shadow(u, v, r, 0.78, (0.17, 0.32), (0.78, 1.48), 0.92);
    let theta = v.atan2(u);
    let (ribs, depth, top, bevel, skirt, tilt) = if ribbed {
        (36.0, 0.065, 0.63, 0.72, 0.755, 1.05)
    } else {
        (58.0, 0.018, 0.75, 0.855, 0.87, 0.42)
    };
    let rib = 0.5 + 0.5 * (ribs * theta).cos();
    let edge = 1.0 - depth * (1.0 - rib).powi(2);
    let cover = (0.5 - (r - edge) * radius).clamp(0.0, 1.0);
    if cover <= 0.0 {
        return Sample::shadow_only(shadow);
    }
    let (dx, dy) = if r > 1e-4 { (u / r, v / r) } else { (0.0, 0.0) };
    let (tx, ty) = (-dy, dx);
    let (slope_r, slope_t, ao, mat) = if r < top {
        // Soft fingerprint dish on the top, still matte under the key light.
        (0.11 * r / top, 0.0, 0.96 + 0.04 * (1.0 - r / top), KNOB_TOP)
    } else if r < bevel {
        let t = (r - top) / (bevel - top);
        (
            lerp(0.42, 1.18, smoothstep(0.0, 0.4, t)),
            0.0,
            0.9 + 0.1 * t,
            KNOB_BEVEL,
        )
    } else if r < skirt {
        (0.0, 0.0, 0.32, KNOB_SKIRT)
    } else {
        let w = ((r - skirt) / (edge - skirt).max(1e-3)).clamp(0.0, 1.0);
        (
            0.14 + 2.45 * w.powf(2.15),
            tilt * (ribs * theta).sin() * (0.5 + 0.5 * w),
            0.68 + 0.32 * rib,
            KNOB_SKIRT,
        )
    };
    Sample {
        cover,
        normal: normal(dx * slope_r + tx * slope_t, dy * slope_r + ty * slope_t),
        mat,
        ao,
        emit: [0.0; 3],
        shadow,
    }
}

/// Signed distance (pixels, negative inside) from a box with rounded corners.
fn rounded_box(a: f32, b: f32, ha: f32, hb: f32, corner: f32) -> f32 {
    let qa = a.abs() - ha + corner;
    let qb = b.abs() - hb + corner;
    let outside = (qa.max(0.0).powi(2) + qb.max(0.0).powi(2)).sqrt();
    outside + qa.max(qb).min(0.0) - corner
}

/// The outward direction of a rounded box's edge at (`a`, `b`).
fn box_gradient(a: f32, b: f32, ha: f32, hb: f32, corner: f32) -> (f32, f32) {
    let e = 0.5;
    let ga = rounded_box(a + e, b, ha, hb, corner) - rounded_box(a - e, b, ha, hb, corner);
    let gb = rounded_box(a, b + e, ha, hb, corner) - rounded_box(a, b - e, ha, hb, corner);
    let l = (ga * ga + gb * gb).sqrt();
    if l > 0.0 {
        (ga / l, gb / l)
    } else {
        (0.0, 0.0)
    }
}

/// A fader cap, long along `a` (half length `ha` pixels) and short along `b`,
/// the direction it travels: rounded edges, a shallow dish for the finger and
/// a white index line across the middle. `swapped` means `a` is the screen's
/// y axis.
fn cap(a: f32, b: f32, ha: f32, hb: f32, swapped: bool) -> Sample {
    let short = 2.0 * hb.min(ha);
    let corner = 0.24 * short;
    let d = rounded_box(a, b, ha, hb, corner);
    // The shadow falls down and right on the screen, whichever way the cap lies.
    let (ox, oy) = (0.14 * short, 0.50 * short);
    let (oa, ob) = if swapped { (oy, ox) } else { (ox, oy) };
    let d_off = rounded_box(a - oa, b - ob, ha, hb, corner);
    let cast = 0.72 * (1.0 - smoothstep(-0.25 * short, 0.6 * short, d_off));
    let near = 0.85 * (1.0 - smoothstep(0.0, 0.12 * short, d));
    let shadow = 1.0 - (1.0 - cast) * (1.0 - near);
    let cover = (0.5 - d).clamp(0.0, 1.0);
    if cover <= 0.0 {
        return Sample::shadow_only(shadow);
    }
    let bevel = 0.30 * short;
    let t = (-d / bevel).clamp(0.0, 1.0);
    let edge = 2.4 * (1.0 - t).powi(2);
    let (ga, gb) = box_gradient(a, b, ha, hb, corner);
    let dish = -0.08 * (b / hb) * t;
    let (sa, sb) = (ga * edge, gb * edge + dish);
    // White index paint sits in a shallow groove across the finger dish.
    let line = 0.065 * short;
    let in_paint = (1.0 - smoothstep(line - 0.55, line + 0.55, b.abs())) * smoothstep(0.42, 0.78, t);
    let groove = in_paint * 0.55;
    let mat = Mat {
        albedo: [lerp(CAP_PLASTIC.albedo[0], CAP_PAINT.albedo[0], in_paint); 3],
        spec: lerp(CAP_PLASTIC.spec, CAP_PAINT.spec, in_paint),
        shine: lerp(CAP_PLASTIC.shine, 48.0, in_paint),
        sheen: CAP_PLASTIC.sheen * (1.0 - in_paint),
    };
    let n = if swapped {
        normal(sb, sa - groove * b.signum())
    } else {
        normal(sa, sb - groove * b.signum())
    };
    Sample {
        cover,
        normal: n,
        mat,
        ao: 1.0 - 0.18 * in_paint,
        emit: [0.0; 3],
        shadow,
    }
}

/// A rubber button: a pillow with rounded corners. Unlit, the diffuser shows
/// a hint of its color; lit, it glows brightest in the middle.
fn button(x: f32, y: f32, hw: f32, hh: f32, led: [f32; 3], lit: bool) -> Sample {
    let short = 2.0 * hw.min(hh);
    let corner = 0.20 * short;
    let d = rounded_box(x, y, hw, hh, corner);
    let d_off = rounded_box(x - 0.06 * short, y - 0.16 * short, hw, hh, corner);
    let cast = 0.55 * (1.0 - smoothstep(-0.1 * short, 0.36 * short, d_off));
    let near = 0.92 * (1.0 - smoothstep(0.0, 0.13 * short, d));
    let shadow = 1.0 - (1.0 - cast) * (1.0 - near);
    let cover = (0.5 - d).clamp(0.0, 1.0);
    if cover <= 0.0 {
        return Sample::shadow_only(shadow);
    }
    let t = (-d / (0.38 * short)).clamp(0.0, 1.0);
    let edge = 1.5 * (1.0 - t).powf(1.7);
    let (gx, gy) = box_gradient(x, y, hw, hh, corner);
    let dish_x = -0.10 * (x / hw.max(1e-3)) * t;
    let dish_y = -0.10 * (y / hh.max(1e-3)) * t;
    let (mat, emit) = if lit {
        let glow = 0.45 + 0.82 * t.powf(0.78);
        // Hot center, but keep the LED's hue — a pure white core washes orange to pink.
        let core = 0.18 * t * t;
        (
            grey(0.011, 0.07, 14.0, 0.0),
            led.map(|c| c * glow + core * (0.25 + 0.75 * c)),
        )
    } else {
        let albedo = led.map(|c| 0.026 + 0.009 * c);
        (
            Mat {
                albedo,
                spec: 0.10,
                shine: 24.0,
                sheen: 0.065,
            },
            [0.0; 3],
        )
    };
    Sample {
        cover,
        normal: normal(gx * edge + dish_x, gy * edge + dish_y),
        mat,
        ao: 0.88 + 0.12 * t,
        emit,
        shadow,
    }
}

/// A round button: a domed lens inside a black bezel. The bezel is the
/// outer eighth of the radius.
fn lens(x: f32, y: f32, radius: f32, led: [f32; 3], lit: bool) -> Sample {
    let (u, v) = (x / radius, y / radius);
    let r = (u * u + v * v).sqrt();
    let shadow = round_shadow(u, v, r, 0.5, (0.05, 0.12), (0.85, 1.25), 0.9);
    let cover = (0.5 - (r - 1.0) * radius).clamp(0.0, 1.0);
    if cover <= 0.0 {
        return Sample::shadow_only(shadow);
    }
    let (dx, dy) = if r > 1e-4 { (u / r, v / r) } else { (0.0, 0.0) };
    const LENS: f32 = 0.86;
    if r > LENS {
        // The bezel: a rounded ring, darker where it meets the lens.
        let t = (r - LENS) / (1.0 - LENS);
        let slope = lerp(-0.9, 1.6, t);
        let ao = 0.55 + 0.45 * smoothstep(0.0, 0.35, t);
        return Sample {
            cover,
            normal: normal(dx * slope, dy * slope),
            mat: BEZEL,
            ao,
            emit: [0.0; 3],
            shadow,
        };
    }
    let q = r / LENS;
    let slope = 0.75 * q.powf(1.5);
    let (mat, emit) = if lit {
        let glow = 0.32 + 0.55 * (1.0 - q * q);
        let core = 0.10 * (1.0 - q).powi(3);
        (
            Mat {
                albedo: [0.006; 3],
                spec: 0.45,
                shine: 90.0,
                sheen: 0.0,
            },
            led.map(|c| c * glow + core),
        )
    } else {
        let albedo = led.map(|c| 0.016 + 0.05 * c);
        (
            Mat {
                albedo,
                spec: 0.60,
                shine: 70.0,
                sheen: 0.10,
            },
            [0.0; 3],
        )
    };
    Sample {
        cover,
        normal: normal(dx * slope, dy * slope),
        mat,
        ao: 0.6 + 0.4 * smoothstep(1.0, 0.85, q),
        emit,
        shadow,
    }
}

/// A jack socket: a turned nickel nut around a black insulator and the hole.
fn jack(x: f32, y: f32, radius: f32) -> Sample {
    let (u, v) = (x / radius, y / radius);
    let r = (u * u + v * v).sqrt();
    let shadow = round_shadow(u, v, r, 0.55, (0.05, 0.10), (0.92, 1.22), 0.75);
    let cover = (0.5 - (r - 1.0) * radius).clamp(0.0, 1.0);
    if cover <= 0.0 {
        return Sample::shadow_only(shadow);
    }
    let (dx, dy) = if r > 1e-4 { (u / r, v / r) } else { (0.0, 0.0) };
    let (slope, mat, ao) = if r > 0.64 {
        // Hex flats on the nut, with fine turning marks between them.
        let flat = [0.0f32, 60.0, 120.0]
            .iter()
            .map(|deg| (u * deg.to_radians().cos() + v * deg.to_radians().sin()).abs())
            .fold(0.0f32, f32::max);
        let flats = 1.0 - 0.08 * (1.0 - smoothstep(0.78, 0.92, flat));
        let turning = 1.0 + 0.12 * (r * radius * 2.8).sin();
        let mut mat = NICKEL;
        mat.albedo = mat.albedo.map(|c| c * turning * flats);
        mat.spec = 0.9;
        (1.55 * (r - 0.82) / 0.18, mat, 0.95)
    } else if r > 0.40 {
        (-0.35, JACK_PLASTIC, 0.7)
    } else {
        let wall = smoothstep(0.28, 0.40, r);
        (-1.35 * wall, JACK_PLASTIC, 0.10 + 0.35 * wall)
    };
    Sample { cover, normal: normal(dx * slope, dy * slope), mat, ao, emit: [0.0; 3], shadow }
}

/// A domed screw head with a hex socket.
fn screw(x: f32, y: f32, radius: f32) -> Sample {
    let (u, v) = (x / radius, y / radius);
    let r = (u * u + v * v).sqrt();
    let shadow = round_shadow(u, v, r, 0.5, (0.06, 0.13), (0.88, 1.28), 0.85);
    let cover = (0.5 - (r - 1.0) * radius).clamp(0.0, 1.0);
    if cover <= 0.0 {
        return Sample::shadow_only(shadow);
    }
    let (dx, dy) = if r > 1e-4 { (u / r, v / r) } else { (0.0, 0.0) };
    // Distance outside a hexagon of inradius 0.34.
    let hex = [0.0f32, 60.0, 120.0]
        .iter()
        .map(|deg| (u * deg.to_radians().cos() + v * deg.to_radians().sin()).abs())
        .fold(0.0f32, f32::max)
        - 0.34;
    if hex < 0.0 {
        let floor = smoothstep(-0.07, 0.0, hex);
        let wall = (1.0 - floor) * 0.9;
        return Sample {
            cover,
            normal: normal(dx * (-0.7 * floor + 0.35 * wall), dy * (-0.7 * floor + 0.55 * wall)),
            mat: SCREW,
            ao: 0.12 + 0.35 * floor,
            emit: [0.0; 3],
            shadow,
        };
    }
    let rim = smoothstep(0.82, 1.0, r);
    let slope = 0.22 + 1.45 * r.powf(2.4) + 0.8 * rim;
    Sample {
        cover,
        normal: normal(dx * slope, dy * slope),
        mat: SCREW,
        ao: 1.0 - 0.15 * rim,
        emit: [0.0; 3],
        shadow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_round_up_in_small_steps() {
        assert_eq!(bucket(10.2), 11);
        assert_eq!(bucket(40.0), 40);
        for px in [41.0, 63.5, 100.0, 333.3] {
            let b = f32::from(bucket(px));
            assert!(b >= px && b <= px * 1.035, "{px} -> {b}");
        }
    }

    #[test]
    fn parts_cover_their_middle_and_shade_their_surroundings() {
        for part in [
            Part::Knob { ribbed: true },
            Part::Knob { ribbed: false },
            Part::Cap { vertical: false },
            Part::Cap { vertical: true },
            Part::Button {
                led: [255, 154, 31],
                lit: true,
            },
            Part::Lens {
                led: [255, 51, 64],
                lit: false,
            },
            Part::Jack,
            Part::Screw,
        ] {
            let image = render(part, 40, 24);
            let [w, h] = image.size;
            let middle = image.pixels[h / 2 * w + w / 2];
            assert_eq!(middle.a(), 255, "{part:?} middle should be opaque");
            assert_eq!(image.pixels[0].a(), 0, "{part:?} corner should be clear");
        }
    }

    #[test]
    fn lit_buttons_glow_in_their_color() {
        let image = render(
            Part::Button {
                led: [255, 154, 31],
                lit: true,
            },
            40,
            20,
        );
        let [w, h] = image.size;
        let c = image.pixels[h / 2 * w + w / 2];
        // Lit orange blows toward white at the core (as on camera) but stays warm.
        assert!(c.r() > 200 && c.r() >= c.g() && c.g() > c.b(), "{c:?}");
        let dark = render(
            Part::Button {
                led: [255, 154, 31],
                lit: false,
            },
            40,
            20,
        );
        let d = dark.pixels[h / 2 * w + w / 2];
        assert!(d.r() < 90, "{d:?}");
    }
}
