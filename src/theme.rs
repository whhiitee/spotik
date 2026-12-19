use egui::{Color32, CornerRadius, Margin, Stroke, Style, Visuals};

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
    bg_base: Color32::from_rgb(12, 12, 14),
    bg_sidebar: Color32::from_rgb(16, 16, 19),
    bg_surface: Color32::from_rgb(22, 22, 26),
    bg_elevated: Color32::from_rgb(30, 30, 36),
    bg_hover: Color32::from_rgb(38, 38, 46),
    bg_player: Color32::from_rgb(14, 14, 17),
    border_subtle: Color32::from_rgb(34, 34, 40),
    border_strong: Color32::from_rgb(54, 54, 64),
    text_primary: Color32::from_rgb(245, 245, 247),
    text_secondary: Color32::from_rgb(168, 168, 178),
    text_muted: Color32::from_rgb(112, 112, 124),
    accent_default: Color32::from_rgb(30, 215, 96),
    danger: Color32::from_rgb(235, 87, 87),
};

pub const SIDEBAR_WIDTH: f32 = 228.0;
pub const SIDEBAR_WIDTH_COMPACT: f32 = 64.0;
pub const PLAYER_BAR_HEIGHT: f32 = 84.0;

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
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.window_margin = Margin::same(14);
    style.spacing.slider_width = 120.0;
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating = true;

    ctx.set_style_of(egui::Theme::Dark, style);
}
