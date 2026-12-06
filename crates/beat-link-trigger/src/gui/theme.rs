//! The look of the interface, modelled on djay Pro for macOS: its palette (black
//! waveform strip, near-black deck headers and library, gray title bar pills,
//! its blue accent and orange / violet deck pair), the system UI font where one
//! is available, and the egui style built from them, in a dark and a light
//! appearance. The system's appearance is followed unless Settings choose one.

use crate::config::Appearance;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Whether the light palette is in use. Set once per frame by [`sync`], from
/// the appearance chosen in Settings (or the system's, by default).
static LIGHT: AtomicBool = AtomicBool::new(false);

/// Whether the interface is currently drawn light.
pub fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// A palette color with a value for each appearance. It reads as a
/// [`Color32`] (by `Deref` and `Into`) for whichever appearance is showing, so
/// it can be used wherever a color is expected; `.get()` gives the color itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    pub dark: Color32,
    pub light: Color32,
}

impl Token {
    pub const fn new(dark: Color32, light: Color32) -> Self {
        Token { dark, light }
    }

    /// The color for the appearance showing now.
    pub fn get(self) -> Color32 {
        self.pick(is_light())
    }

    pub fn pick(self, light: bool) -> Color32 {
        if light {
            self.light
        } else {
            self.dark
        }
    }
}

impl std::ops::Deref for Token {
    type Target = Color32;

    fn deref(&self) -> &Color32 {
        if is_light() {
            &self.light
        } else {
            &self.dark
        }
    }
}

impl From<Token> for Color32 {
    fn from(token: Token) -> Color32 {
        token.get()
    }
}

/// Palette tokens, taken from djay Pro's own resources for the dark
/// appearance, with macOS-style light counterparts. Every color the interface
/// uses comes from here; waveforms keep rekordbox's colors, and the waveform
/// strip stays black in both appearances.
pub mod pal {
    use super::Token;
    use eframe::egui::Color32;

    const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
        Color32::from_rgb(r, g, b)
    }
    const fn t(dark: Color32, light: Color32) -> Token {
        Token::new(dark, light)
    }
    /// A translucent wash of white (dark appearance) or black (light).
    const fn wash(dark_alpha: u8, light_alpha: u8) -> Token {
        Token::new(
            Color32::from_rgba_premultiplied(dark_alpha, dark_alpha, dark_alpha, dark_alpha),
            Color32::from_black_alpha(light_alpha),
        )
    }

    /// Deck headers.
    pub const BG_DECKS: Token = t(rgb(0x07, 0x09, 0x0a), rgb(0xec, 0xec, 0xee));
    /// Behind waveforms: black in both appearances, as on the players.
    pub const BG_WAVE: Color32 = rgb(0x00, 0x00, 0x00);
    /// Library page bars and the footer.
    pub const BG_BAR: Token = t(rgb(0x1d, 0x1d, 0x1f), rgb(0xe8, 0xe8, 0xea));
    /// Library content (tables, pages).
    pub const BG_LIBRARY: Token = t(rgb(0x10, 0x11, 0x12), rgb(0xff, 0xff, 0xff));
    /// The source list on the left of the library.
    pub const BG_SIDEBAR: Token = t(rgb(0x10, 0x11, 0x12), rgb(0xf5, 0xf5, 0xf7));
    /// The selected source list row.
    pub const BG_SIDEBAR_SELECTED: Token = t(rgb(0x4a, 0x4a, 0x4d), rgb(0xd8, 0xd8, 0xdc));
    /// Popovers, inspector panels and cards (djay's popover content).
    pub const BG_CARD: Token = t(rgb(0x22, 0x22, 0x26), rgb(0xf6, 0xf6, 0xf8));
    /// Popover chrome.
    pub const BG_POPOVER: Token = t(rgb(0x34, 0x35, 0x3a), rgb(0xec, 0xec, 0xef));
    /// Alternate table rows.
    pub const BG_ROW_ALT: Token = t(rgb(0x16, 0x18, 0x19), rgb(0xf4, 0xf5, 0xf7));
    /// Buttons and segmented controls at rest (djay's title bar pills).
    pub const BG_CONTROL: Token = t(rgb(0x31, 0x33, 0x34), rgb(0xe3, 0xe3, 0xe6));
    pub const BG_CONTROL_HOVER: Token = t(rgb(0x3d, 0x3f, 0x41), rgb(0xd9, 0xd9, 0xdd));
    pub const BG_CONTROL_ACTIVE: Token = t(rgb(0x4a, 0x4a, 0x4d), rgb(0xcb, 0xcb, 0xd0));
    /// Controls on the window chrome (toolbar pills, source list rows): washes
    /// rather than solid grays, so on the opaque bars they match the controls
    /// above and over Liquid Glass they let the glass show through.
    pub const CHROME_CONTROL: Token = wash(22, 14);
    pub const CHROME_CONTROL_HOVER: Token = wash(34, 22);
    pub const CHROME_CONTROL_ACTIVE: Token = wash(52, 34);
    /// The rim on title bar pill groups.
    pub const CHROME_EDGE: Token = wash(70, 40);
    /// What Liquid Glass is tinted toward: the bar color, partly, so the glass
    /// keeps the chrome's appearance and its text legible over any desktop.
    pub const GLASS_TINT: Token = t(
        Color32::from_rgba_premultiplied(0x11, 0x11, 0x13, 0x99),
        Color32::from_rgba_premultiplied(0x91, 0x91, 0x92, 0x99),
    );
    /// Text and search fields.
    pub const BG_FIELD: Token = t(rgb(0x2b, 0x2c, 0x33), rgb(0xec, 0xec, 0xef));
    /// Hairlines between panels.
    pub const SEPARATOR: Token = t(rgb(0x1e, 0x1f, 0x22), rgb(0xe0, 0xe0, 0xe3));
    /// Hairlines that need to show against cards.
    pub const SEPARATOR_STRONG: Token = t(rgb(0x34, 0x35, 0x3a), rgb(0xcc, 0xcc, 0xd1));

    /// The Settings window's page: djay's `backgroundColor` (dark), white (light).
    pub const SHEET: Token = t(rgb(0x21, 0x21, 0x26), rgb(0xff, 0xff, 0xff));
    /// Groups of settings on it: Aside's panel, the text color at 3%, with no rim.
    pub const PANEL: Token = wash(8, 8);
    /// The hairline between rows in a panel: djay's `whiteTransparent7`.
    pub const PANEL_HAIRLINE: Token = wash(18, 14);
    /// The Settings window's pane icon tiles, from djay's named colors (its
    /// `Assets.car`): greyText, blue, orange, violet, pink and red. The same in
    /// both appearances, as System Settings draws its own.
    pub const TILE_GRAY: Color32 = rgb(0x7f, 0x7f, 0x7f);
    pub const TILE_BLUE: Color32 = rgb(0x33, 0x99, 0xff);
    pub const TILE_ORANGE: Color32 = rgb(0xff, 0x95, 0x00);
    pub const TILE_VIOLET: Color32 = rgb(0x65, 0x49, 0xf2);
    pub const TILE_PINK: Color32 = rgb(0xe6, 0x5c, 0xcf);
    pub const TILE_RED: Color32 = rgb(0xff, 0x4c, 0x6a);

    pub const TEXT: Token = t(rgb(0xff, 0xff, 0xff), rgb(0x1d, 0x1d, 0x1f));
    pub const TEXT_DIM: Token = t(rgb(0x98, 0x99, 0x9c), rgb(0x6e, 0x6e, 0x73));
    pub const TEXT_FAINT: Token = t(rgb(0x7c, 0x7d, 0x81), rgb(0x8e, 0x8e, 0x93));
    /// Text and hairlines drawn over the black waveform strip, the same in
    /// both appearances.
    pub const WAVE_TEXT_DIM: Color32 = rgb(0x98, 0x99, 0x9c);
    pub const WAVE_TEXT_FAINT: Color32 = rgb(0x7c, 0x7d, 0x81);
    pub const WAVE_EDGE: Color32 = rgb(0x34, 0x35, 0x3a);

    /// Selection and primary actions.
    pub const ACCENT: Token = t(rgb(0x33, 0x99, 0xff), rgb(0x00, 0x7a, 0xff));
    pub const ACCENT_SOFT: Token = t(
        Color32::from_rgba_premultiplied(0x0d, 0x26, 0x40, 0xa0),
        Color32::from_rgba_premultiplied(0x00, 0x17, 0x30, 0x30),
    );

    pub const OK: Token = t(rgb(0x4e, 0xd9, 0x41), rgb(0x2a, 0xa1, 0x3a));
    pub const WARN: Token = t(rgb(0xff, 0x95, 0x00), rgb(0xd9, 0x78, 0x00));
    pub const ERR: Token = t(rgb(0xff, 0x4c, 0x6a), rgb(0xe0, 0x23, 0x4a));

    /// Player state indicators.
    pub const MASTER: Color32 = rgb(0xff, 0x95, 0x00);
    pub const SYNC: Color32 = rgb(0x33, 0x99, 0xff);
    pub const ON_AIR: Color32 = rgb(0xff, 0x33, 0x55);
    pub const PLAY: Color32 = rgb(0x4e, 0xd9, 0x41);
    pub const LED_OFF: Token = t(rgb(0x34, 0x35, 0x3a), rgb(0xc7, 0xc7, 0xcc));

    /// Beat grid on waveforms: beats, downbeats, bar numbers.
    pub const BEAT: Color32 = Color32::from_rgba_premultiplied(77, 77, 77, 77);
    pub const DOWNBEAT: Color32 = Color32::from_rgba_premultiplied(0xb5, 0x8d, 0x12, 0xbe);
    pub const DOWNBEAT_SOLID: Color32 = rgb(0xf2, 0xc7, 0x18);
    pub const BAR_NUMBER: Color32 = rgb(0xb2, 0xb2, 0xb2);
    /// Loops on waveforms: rekordbox's pad blue (its AU and Q buttons when on),
    /// which rbxport draws loop bands in. Painted behind waveforms and in the
    /// strip under them, never over them.
    pub const LOOP: Color32 = rgb(0x35, 0x71, 0xe3);
    /// The letter on a hot cue badge.
    pub const CUE_LETTER: Color32 = rgb(0x00, 0x00, 0x00);
    /// The red rekordbox draws an uncolored (or red) memory cue in on a deck.
    pub const MEMORY_CUE: Color32 = rgb(0xea, 0x33, 0x23);

    /// Song sections (rekordbox phrases), from djay's pad palette.
    pub const PHRASE_INTRO: Color32 = rgb(0x33, 0x99, 0xff);
    pub const PHRASE_BUILD: Color32 = rgb(0xf2, 0xc7, 0x18);
    pub const PHRASE_DROP: Color32 = rgb(0xff, 0x4c, 0x6a);
    pub const PHRASE_GROOVE: Color32 = rgb(0xa8, 0x2e, 0xe6);
    pub const PHRASE_OUTRO: Color32 = rgb(0x4e, 0xd9, 0x41);

    /// Deck identity colors, in player-number order: djay's orange / violet
    /// crossfader pair, then its pad palette for decks three to six.
    pub const DECKS: [Color32; 6] = [
        rgb(0xff, 0x95, 0x00),
        rgb(0x8b, 0x74, 0xff),
        rgb(0x33, 0x99, 0xff),
        rgb(0x4e, 0xd9, 0x41),
        rgb(0xe6, 0x5c, 0xcf),
        rgb(0xf2, 0xc7, 0x18),
    ];
}

/// The identity color of a player.
pub fn deck_color(number: u8) -> Color32 {
    pal::DECKS[usize::from(number.max(1) - 1) % pal::DECKS.len()]
}

/// Corner radii, from small (chips) to large (cards and windows).
pub const R_SMALL: u8 = 4;
pub const R_MED: u8 = 6;
pub const R_LARGE: u8 = 10;
/// Title bar pill groups.
pub const R_PILL: u8 = 14;

/// Named text styles beyond egui's defaults.
pub fn display_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn mono_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// The face the players' own screens are set in, for the CDJ Screens window (and
/// any other copy of hardware readouts): Helvetica Neue, or the nearest face the
/// system has, with the UI fonts behind it for anything it lacks.
pub fn cdj_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(CDJ_FAMILY.into()))
}

const CDJ_FAMILY: &str = "cdj";
const CDJ_FONTS: &[&str] = &[
    "/System/Library/Fonts/HelveticaNeue.ttc",
    "/System/Library/Fonts/Helvetica.ttc",
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "C:\\Windows\\Fonts\\arial.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
];

/// System fonts worth trying, in order: the proportional UI face and a monospaced
/// face for numbers that change (times, BPM) and for code.
const UI_FONTS: &[&str] = &[
    "/System/Library/Fonts/SFNS.ttf",
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "C:\\Windows\\Fonts\\segoeui.ttf",
    "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
];
const MONO_FONTS: &[&str] = &[
    "/System/Library/Fonts/SFNSMono.ttf",
    "/System/Library/Fonts/Menlo.ttc",
    "C:\\Windows\\Fonts\\consola.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
];

fn load_first(candidates: &[&str]) -> Option<(String, Vec<u8>)> {
    candidates.iter().find_map(|path| {
        let bytes = std::fs::read(path).ok()?;
        // egui panics on fonts it cannot parse, so check first.
        ab_glyph::FontRef::try_from_slice(&bytes).ok()?;
        Some((path.to_string(), bytes))
    })
}

/// Install the system UI fonts ahead of egui's bundled ones, which stay as
/// fallbacks for symbols and emoji.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    for (family, candidates, key) in [
        (FontFamily::Proportional, UI_FONTS, "system-ui"),
        (FontFamily::Monospace, MONO_FONTS, "system-mono"),
    ] {
        if let Some((path, bytes)) = load_first(candidates) {
            log::debug!("Using {path} for {family:?} text");
            fonts
                .font_data
                .insert(key.to_string(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, key.to_string());
        }
    }
    // The players' face, then everything the proportional family falls back on,
    // so a title in any script still draws. Always bound, even with no face found.
    let mut cdj = Vec::new();
    if let Some((path, bytes)) = load_first(CDJ_FONTS) {
        log::debug!("Using {path} for CDJ screen text");
        fonts.font_data.insert(
            CDJ_FAMILY.to_string(),
            Arc::new(FontData::from_owned(bytes)),
        );
        cdj.push(CDJ_FAMILY.to_string());
    }
    cdj.extend(
        fonts
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default(),
    );
    fonts
        .families
        .insert(FontFamily::Name(CDJ_FAMILY.into()), cdj);
    ctx.set_fonts(fonts);
}

fn widget(bg: Color32, fg: Color32, stroke: Color32) -> egui::style::WidgetVisuals {
    egui::style::WidgetVisuals {
        bg_fill: bg,
        weak_bg_fill: bg,
        bg_stroke: Stroke::new(1.0_f32, stroke),
        corner_radius: CornerRadius::same(R_MED),
        fg_stroke: Stroke::new(1.0_f32, fg),
        expansion: 0.0,
    }
}

/// The egui style for one appearance.
fn style(light: bool) -> egui::Style {
    let c = |token: Token| token.pick(light);
    let mut style = egui::Style {
        visuals: if light {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        },
        ..Default::default()
    };
    style.text_styles = [
        (
            TextStyle::Small,
            FontId::new(11.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(13.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Heading,
            FontId::new(22.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(12.5, FontFamily::Monospace),
        ),
    ]
    .into();

    let s = &mut style.spacing;
    s.item_spacing = egui::vec2(8.0, 6.0);
    s.button_padding = egui::vec2(10.0, 4.0);
    s.interact_size = egui::vec2(28.0, 24.0);
    s.combo_height = 320.0;
    s.window_margin = Margin::same(14);
    s.menu_margin = Margin::same(6);
    s.indent = 16.0;
    s.slider_width = 140.0;
    s.scroll = egui::style::ScrollStyle::floating();

    // Hover and press rims: a wash of the text color.
    let rim = |alpha: u8| {
        if light {
            Color32::from_black_alpha(alpha)
        } else {
            Color32::from_white_alpha(alpha)
        }
    };
    let shadow = if light { 0.45 } else { 1.0 };
    let v = &mut style.visuals;
    v.dark_mode = !light;
    v.override_text_color = None;
    v.panel_fill = c(pal::BG_LIBRARY);
    v.window_fill = c(pal::BG_CARD);
    v.window_stroke = Stroke::new(1.0_f32, c(pal::SEPARATOR_STRONG));
    v.window_corner_radius = CornerRadius::same(R_LARGE);
    v.menu_corner_radius = CornerRadius::same(R_MED + 2);
    v.window_shadow = Shadow {
        offset: [0, 10],
        blur: 30,
        spread: 0,
        color: Color32::from_black_alpha((140.0 * shadow) as u8),
    };
    v.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha((120.0 * shadow) as u8),
    };
    v.extreme_bg_color = c(pal::BG_FIELD);
    v.faint_bg_color = c(pal::BG_ROW_ALT);
    v.code_bg_color = c(pal::BG_FIELD);
    v.hyperlink_color = c(pal::ACCENT);
    v.warn_fg_color = c(pal::WARN);
    v.error_fg_color = c(pal::ERR);
    v.selection.bg_fill = c(pal::ACCENT).gamma_multiply(if light { 0.3 } else { 0.45 });
    v.selection.stroke = Stroke::new(1.0_f32, c(pal::TEXT));
    v.striped = true;
    v.slider_trailing_fill = true;
    v.handle_shape = egui::style::HandleShape::Rect { aspect_ratio: 0.55 };
    v.collapsing_header_frame = false;
    v.indent_has_left_vline = false;
    v.interact_cursor = Some(egui::CursorIcon::PointingHand);

    v.widgets.noninteractive = widget(c(pal::BG_CARD), c(pal::TEXT_DIM), c(pal::SEPARATOR_STRONG));
    v.widgets.inactive = widget(c(pal::BG_CONTROL), c(pal::TEXT), Color32::TRANSPARENT);
    v.widgets.hovered = widget(c(pal::BG_CONTROL_HOVER), c(pal::TEXT), rim(18));
    v.widgets.active = widget(c(pal::BG_CONTROL_ACTIVE), c(pal::TEXT), rim(30));
    v.widgets.open = widget(c(pal::BG_CONTROL_HOVER), c(pal::TEXT), rim(18));
    style
}

/// Install the fonts and a style for each appearance. egui then switches
/// between them as the appearance changes; [`sync`] keeps the palette in step.
pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_style_of(egui::Theme::Dark, style(false));
    ctx.set_style_of(egui::Theme::Light, style(true));
}

/// Follow the chosen appearance (the system's when that is the choice) and
/// point the palette at it. Returns whether the interface is now light. Call
/// at the start of every frame, before anything is painted.
pub fn sync(ctx: &egui::Context, appearance: Appearance) -> bool {
    let preference = match appearance {
        Appearance::System => egui::ThemePreference::System,
        Appearance::Light => egui::ThemePreference::Light,
        Appearance::Dark => egui::ThemePreference::Dark,
    };
    if ctx.options(|o| o.theme_preference) != preference {
        ctx.set_theme(preference);
    }
    let light = ctx.theme() == egui::Theme::Light;
    LIGHT.store(light, Ordering::Relaxed);
    light
}

/// Dark widget style for the CDJ Screens window only. The players' displays are
/// always dark; applying this on a `Ui` avoids flipping the global theme mid-
/// frame (which re-enters AppKit drawRect on the glass root window and aborts).
pub fn style_cdj_screens(ui: &mut egui::Ui) {
    *ui.style_mut() = style(false);
}

/// Point [`Token::get`] at the dark or light palette without changing egui's
/// theme preference (safe mid-frame; [`sync`] still owns the real appearance).
pub fn pin_palette(light: bool) {
    LIGHT.store(light, Ordering::Relaxed);
}
