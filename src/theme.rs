use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, Style,
    TextStyle, Visuals,
};
use std::sync::Arc;

/// Minimalist Windows 11 Obsidian dark palette inspired by Fluent Dark & Spotify.
pub struct Palette {
    pub bg_base: Color32,
    pub bg_sidebar: Color32,
    pub bg_surface: Color32,
    pub bg_elevated: Color32,
    pub bg_hover: Color32,
    pub bg_player: Color32,
    pub border_subtle: Color32,
    pub border_strong: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent_default: Color32,
    pub danger: Color32,
}

pub const PALETTE: Palette = Palette {
    bg_base: Color32::from_rgb(10, 10, 13),
    bg_sidebar: Color32::from_rgb(14, 14, 18),
    bg_surface: Color32::from_rgb(20, 20, 25),
    bg_elevated: Color32::from_rgb(28, 28, 35),
    bg_hover: Color32::from_rgb(36, 36, 45),
    bg_player: Color32::from_rgb(12, 12, 16),
    border_subtle: Color32::from_rgb(32, 32, 40),
    border_strong: Color32::from_rgb(56, 56, 68),
    text_primary: Color32::from_rgb(245, 245, 247),
    text_secondary: Color32::from_rgb(168, 168, 178),
    text_muted: Color32::from_rgb(112, 112, 124),
    accent_default: Color32::from_rgb(30, 215, 96),
    danger: Color32::from_rgb(235, 87, 87),
};

pub const SIDEBAR_WIDTH: f32 = 236.0;
pub const SIDEBAR_WIDTH_COMPACT: f32 = 68.0;
pub const PLAYER_BAR_HEIGHT: f32 = 86.0;

/// Loads native Windows 11 Segoe UI / Segoe UI Semibold / Consolas fonts so Cyrillic & Latin render razor-sharp.
pub fn install_windows_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let regular_candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\SegoeUI.ttf",
        r"C:\Windows\Fonts\calibri.ttf",
    ];
    let semibold_candidates = [
        r"C:\Windows\Fonts\seguisb.ttf",
        r"C:\Windows\Fonts\segoeuib.ttf",
    ];
    let mono_candidates = [
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\cascadiamono.ttf",
    ];

    for path in regular_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "segoe_ui".to_owned(),
                Arc::new(FontData::from_owned(bytes)),
            );
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "segoe_ui".to_owned());
            break;
        }
    }

    let proportional_fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let semibold_entry = fonts
        .families
        .entry(FontFamily::Name("Semibold".into()))
        .or_default();
    for path in semibold_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "segoe_ui_semibold".to_owned(),
                Arc::new(FontData::from_owned(bytes)),
            );
            semibold_entry.insert(0, "segoe_ui_semibold".to_owned());
            break;
        }
    }
    for f in proportional_fallback {
        if !semibold_entry.contains(&f) {
            semibold_entry.push(f);
        }
    }

    for path in mono_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "consolas".to_owned(),
                Arc::new(FontData::from_owned(bytes)),
            );
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "consolas".to_owned());
            break;
        }
    }

    ctx.set_fonts(fonts);
}

pub fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 * inv + b.r() as f32 * t) as u8,
        (a.g() as f32 * inv + b.g() as f32 * t) as u8,
        (a.b() as f32 * inv + b.b() as f32 * t) as u8,
        (a.a() as f32 * inv + b.a() as f32 * t) as u8,
    )
}

pub fn with_alpha(c: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
}

pub fn apply_theme(ctx: &egui::Context, accent: Color32) {
    let mut style = Style::default();
    let mut visuals = Visuals::dark();

    visuals.window_fill = PALETTE.bg_elevated;
    visuals.panel_fill = PALETTE.bg_base;
    visuals.faint_bg_color = PALETTE.bg_surface;
    visuals.extreme_bg_color = Color32::from_rgb(8, 8, 10);

    visuals.selection.bg_fill = with_alpha(accent, 64);
    visuals.selection.stroke = Stroke::new(1.0, accent);

    visuals.hyperlink_color = accent;
    visuals.warn_fg_color = Color32::from_rgb(245, 190, 65);
    visuals.error_fg_color = PALETTE.danger;

    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.window_stroke = Stroke::new(1.0, PALETTE.border_subtle);

    visuals.widgets.noninteractive.bg_fill = PALETTE.bg_surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, PALETTE.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, PALETTE.text_secondary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = PALETTE.bg_surface;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::TRANSPARENT);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, PALETTE.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = PALETTE.bg_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, PALETTE.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, PALETTE.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = blend(PALETTE.bg_hover, accent, 0.25);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, PALETTE.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    style.visuals = visuals;
    style.text_styles = [
        (TextStyle::Heading, FontId::new(26.0, FontFamily::Proportional)),
        (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
        (TextStyle::Button, FontId::new(13.5, FontFamily::Proportional)),
        (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
        (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
    ]
    .into();
    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(14.0, 7.0);
    style.spacing.window_margin = Margin::same(16);
    style.spacing.slider_width = 116.0;
    style.spacing.scroll.bar_width = 7.0;
    style.spacing.scroll.floating = true;

    ctx.set_style_of(egui::Theme::Dark, style);
}
