//! Colours, spacing and fonts: a calm look with one accent colour, for dark and light mode.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow, Stroke, TextStyle,
    Theme, Visuals,
};
use std::sync::Arc;

/// All colours of one theme.
pub struct Palette {
    /// Window background.
    pub bg: Color32,
    /// Cards and dialogs.
    pub surface: Color32,
    /// Slightly raised areas inside cards (placeholders, table headers, inputs).
    pub raised: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_weak: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    /// Accent tint for chips and selected items.
    pub accent_soft: Color32,
    /// Text on an accent-filled button.
    pub on_accent: Color32,
    pub positive: Color32,
    pub warning: Color32,
    pub warning_soft: Color32,
    pub danger: Color32,
    pub neutral_soft: Color32,
    /// Plot line.
    pub chart: Color32,
}

const fn rgb(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// Dark theme colours.
pub const DARK: Palette = Palette {
    bg: rgb(0x0f1115),
    surface: rgb(0x181b21),
    raised: rgb(0x20242c),
    border: rgb(0x2a2f39),
    text: rgb(0xe8eaef),
    text_weak: rgb(0x9aa1ae),
    text_faint: rgb(0x6b7280),
    accent: rgb(0x6c9cff),
    accent_soft: rgb(0x1f2b45),
    on_accent: rgb(0x0b1020),
    positive: rgb(0x4cc38a),
    warning: rgb(0xf0b44c),
    warning_soft: rgb(0x3a2f1a),
    danger: rgb(0xf07171),
    neutral_soft: rgb(0x262a33),
    chart: rgb(0x6c9cff),
};

/// Light theme colours.
pub const LIGHT: Palette = Palette {
    bg: rgb(0xf3f4f7),
    surface: rgb(0xffffff),
    raised: rgb(0xf1f3f6),
    border: rgb(0xe1e4ea),
    text: rgb(0x161a22),
    text_weak: rgb(0x5d6573),
    text_faint: rgb(0x8b93a1),
    accent: rgb(0x2f66e0),
    accent_soft: rgb(0xe6edfd),
    on_accent: rgb(0xffffff),
    positive: rgb(0x16834f),
    warning: rgb(0xa86400),
    warning_soft: rgb(0xfdf1dc),
    danger: rgb(0xc73636),
    neutral_soft: rgb(0xeceef2),
    chart: rgb(0x2f66e0),
};

/// The palette for the theme the given `Ui` is drawn with.
pub fn palette(ui: &egui::Ui) -> &'static Palette {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

/// Spacing grid (points).
pub mod space {
    pub const XS: f32 = 4.0;
    pub const S: f32 = 8.0;
    pub const M: f32 = 12.0;
    pub const L: f32 = 16.0;
    pub const XL: f32 = 24.0;
    pub const XXL: f32 = 32.0;
}

/// Corner radius of cards.
pub const CARD_RADIUS: u8 = 12;
/// Corner radius of buttons, inputs and chips.
pub const CONTROL_RADIUS: u8 = 8;

/// Font family with a semibold face.
pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

/// Font family with a bold face.
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Loads Segoe UI (regular, semibold, bold) from the Windows font folder, if present, and makes
/// it the main face. Glyphs it lacks (CJK ...) still come from the system fallback. Without
/// these files the built-in fonts are used for all three families.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let proportional = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    let load = |file: &str| std::fs::read(dir.join("Fonts").join(file)).ok();
    let regular = load("segoeui.ttf");
    let has_regular = regular.is_some();
    if let Some(bytes) = regular {
        fonts.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(bytes)));
        if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
            list.insert(0, "segoe".into());
        }
    }
    for (family, name, file) in [(semibold(), "segoe-semibold", "seguisb.ttf"), (bold(), "segoe-bold", "segoeuib.ttf")]
    {
        let mut list = Vec::new();
        if let Some(bytes) = load(file) {
            fonts.font_data.insert(name.into(), Arc::new(FontData::from_owned(bytes)));
            list.push(name.to_string());
        }
        if has_regular {
            list.push("segoe".to_string());
        }
        list.extend(proportional.iter().cloned());
        fonts.families.insert(family, list);
    }
    ctx.set_fonts(fonts);
}

/// Applies spacing, text sizes and both colour schemes.
pub fn apply_style(ctx: &egui::Context) {
    for (theme, pal) in [(Theme::Dark, &DARK), (Theme::Light, &LIGHT)] {
        ctx.style_mut_of(theme, |style| {
            style.text_styles = [
                (TextStyle::Small, FontId::proportional(12.0)),
                (TextStyle::Body, FontId::proportional(14.0)),
                (TextStyle::Button, FontId::proportional(14.0)),
                (TextStyle::Heading, FontId::new(20.0, semibold())),
                (TextStyle::Monospace, FontId::monospace(12.5)),
            ]
            .into();
            let sp = &mut style.spacing;
            sp.item_spacing = egui::vec2(space::S, space::S);
            sp.button_padding = egui::vec2(space::M, 5.0);
            sp.interact_size = egui::vec2(32.0, 30.0);
            sp.window_margin = Margin::same(space::L as i8);
            sp.menu_margin = Margin::same(6);
            sp.combo_height = 320.0;
            sp.icon_width = 16.0;
            sp.icon_width_inner = 9.0;
            style.visuals = visuals(theme, pal);
            style.animation_time = 0.12;
        });
    }
}

fn visuals(theme: Theme, pal: &Palette) -> Visuals {
    let mut v = match theme {
        Theme::Dark => Visuals::dark(),
        Theme::Light => Visuals::light(),
    };
    let radius = CornerRadius::same(CONTROL_RADIUS);
    v.panel_fill = pal.bg;
    v.window_fill = pal.surface;
    v.window_stroke = Stroke::new(1.0, pal.border);
    v.window_corner_radius = CornerRadius::same(CARD_RADIUS + 2);
    v.menu_corner_radius = CornerRadius::same(10);
    let shadow_alpha = if theme == Theme::Dark { 120 } else { 28 };
    v.window_shadow = Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(shadow_alpha) };
    v.popup_shadow = Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(shadow_alpha / 2) };
    v.faint_bg_color = pal.raised;
    v.extreme_bg_color = pal.raised;
    v.text_edit_bg_color = Some(pal.raised);
    v.hyperlink_color = pal.accent;
    v.warn_fg_color = pal.warning;
    v.error_fg_color = pal.danger;
    v.selection.bg_fill = pal.accent_soft;
    v.selection.stroke = Stroke::new(1.0, pal.accent);
    v.override_text_color = None;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = pal.surface;
    w.noninteractive.weak_bg_fill = pal.surface;
    w.noninteractive.bg_stroke = Stroke::new(1.0, pal.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, pal.text);
    w.noninteractive.corner_radius = radius;

    w.inactive.bg_fill = pal.raised;
    w.inactive.weak_bg_fill = pal.raised;
    w.inactive.bg_stroke = Stroke::new(1.0, pal.border);
    w.inactive.fg_stroke = Stroke::new(1.0, pal.text);
    w.inactive.corner_radius = radius;

    let hover_fill = pal.raised.lerp_to_gamma(pal.text, 0.06);
    w.hovered.bg_fill = hover_fill;
    w.hovered.weak_bg_fill = hover_fill;
    w.hovered.bg_stroke = Stroke::new(1.0, pal.border.lerp_to_gamma(pal.text, 0.2));
    w.hovered.fg_stroke = Stroke::new(1.0, pal.text);
    w.hovered.corner_radius = radius;
    w.hovered.expansion = 0.0;

    let active_fill = pal.raised.lerp_to_gamma(pal.text, 0.12);
    w.active.bg_fill = active_fill;
    w.active.weak_bg_fill = active_fill;
    w.active.bg_stroke = Stroke::new(1.0, pal.accent);
    w.active.fg_stroke = Stroke::new(1.0, pal.text);
    w.active.corner_radius = radius;
    w.active.expansion = 0.0;

    w.open.bg_fill = pal.raised;
    w.open.weak_bg_fill = pal.raised;
    w.open.bg_stroke = Stroke::new(1.0, pal.accent);
    w.open.fg_stroke = Stroke::new(1.0, pal.text);
    w.open.corner_radius = radius;
    v
}
