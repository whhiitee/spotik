use egui::{Color32, Rect, Stroke, Ui, pos2, vec2};

/// Crisp vector icons drawn directly via egui::Painter (DPI-independent, zero font glyph fallback issues).
#[derive(Debug, Clone, Copy)]
pub enum Icon {
    Play,
    Pause,
    Next,
    Prev,
    Shuffle,
    Repeat,
    RepeatOne,
    Heart { filled: bool },
    Volume { level: f32, muted: bool },
    Search,
    #[allow(dead_code)]
    Home,
    #[allow(dead_code)]
    Folder,
    Lyrics,
    Queue,
    Settings,
    Sliders,
    Devices,
    SidebarToggle,
    MusicNote,
    Wave,
    ThumbsDown,
}

pub fn draw_icon(ui: &Ui, rect: Rect, icon: Icon, color: Color32) {
    let p = ui.painter();
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.42;
    let stroke = Stroke::new((r * 0.22).clamp(1.2, 2.0), color);

    match icon {
        Icon::Play => {
            let pts = vec![
                pos2(c.x - r * 0.55, c.y - r * 0.8),
                pos2(c.x - r * 0.55, c.y + r * 0.8),
                pos2(c.x + r * 0.78, c.y),
            ];
            p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Pause => {
            let w = r * 0.36;
            let h = r * 0.82;
            let gap = r * 0.22;
            p.rect_filled(
                Rect::from_min_max(pos2(c.x - gap - w, c.y - h), pos2(c.x - gap, c.y + h)),
                1.5,
                color,
            );
            p.rect_filled(
                Rect::from_min_max(pos2(c.x + gap, c.y - h), pos2(c.x + gap + w, c.y + h)),
                1.5,
                color,
            );
        }
        Icon::Next => {
            let pts = vec![
                pos2(c.x - r * 0.65, c.y - r * 0.65),
                pos2(c.x - r * 0.65, c.y + r * 0.65),
                pos2(c.x + r * 0.32, c.y),
            ];
            p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
            p.rect_filled(
                Rect::from_min_max(
                    pos2(c.x + r * 0.4, c.y - r * 0.65),
                    pos2(c.x + r * 0.68, c.y + r * 0.65),
                ),
                1.0,
                color,
            );
        }
        Icon::Prev => {
            let pts = vec![
                pos2(c.x + r * 0.65, c.y - r * 0.65),
                pos2(c.x + r * 0.65, c.y + r * 0.65),
                pos2(c.x - r * 0.32, c.y),
            ];
            p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
            p.rect_filled(
                Rect::from_min_max(
                    pos2(c.x - r * 0.68, c.y - r * 0.65),
                    pos2(c.x - r * 0.4, c.y + r * 0.65),
                ),
                1.0,
                color,
            );
        }
        Icon::Shuffle => {
            p.line_segment(
                [pos2(c.x - r * 0.85, c.y - r * 0.45), pos2(c.x + r * 0.85, c.y + r * 0.45)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x - r * 0.85, c.y + r * 0.45), pos2(c.x + r * 0.85, c.y - r * 0.45)],
                stroke,
            );
            // Tiny arrowheads on right side
            p.line_segment(
                [pos2(c.x + r * 0.5, c.y - r * 0.62), pos2(c.x + r * 0.85, c.y - r * 0.45)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x + r * 0.5, c.y + r * 0.62), pos2(c.x + r * 0.85, c.y + r * 0.45)],
                stroke,
            );
        }
        Icon::Repeat | Icon::RepeatOne => {
            let box_rect = Rect::from_center_size(c, vec2(r * 1.65, r * 1.1));
            p.rect_stroke(box_rect, 3.0, stroke, egui::StrokeKind::Middle);
            if matches!(icon, Icon::RepeatOne) {
                p.text(
                    c,
                    egui::Align2::CENTER_CENTER,
                    "1",
                    egui::FontId::proportional(r * 0.95),
                    color,
                );
            }
        }
        Icon::Heart { filled } => {
            let top = c.y - r * 0.25;
            let bot = c.y + r * 0.8;
            let left = pos2(c.x - r * 0.42, top);
            let right = pos2(c.x + r * 0.42, top);
            let hr = r * 0.46;
            if filled {
                p.circle_filled(left, hr, color);
                p.circle_filled(right, hr, color);
                let tri = vec![
                    pos2(c.x - r * 0.82, top + r * 0.14),
                    pos2(c.x + r * 0.82, top + r * 0.14),
                    pos2(c.x, bot),
                ];
                p.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
            } else {
                p.circle_stroke(left, hr * 0.92, stroke);
                p.circle_stroke(right, hr * 0.92, stroke);
                p.line_segment([pos2(c.x - r * 0.78, top + r * 0.18), pos2(c.x, bot)], stroke);
                p.line_segment([pos2(c.x + r * 0.78, top + r * 0.18), pos2(c.x, bot)], stroke);
            }
        }
        Icon::Volume { level, muted } => {
            let pts = vec![
                pos2(c.x - r * 0.85, c.y - r * 0.35),
                pos2(c.x - r * 0.45, c.y - r * 0.35),
                pos2(c.x - r * 0.05, c.y - r * 0.75),
                pos2(c.x - r * 0.05, c.y + r * 0.75),
                pos2(c.x - r * 0.45, c.y + r * 0.35),
                pos2(c.x - r * 0.85, c.y + r * 0.35),
            ];
            p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
            if muted || level <= 0.01 {
                p.line_segment(
                    [pos2(c.x + r * 0.25, c.y - r * 0.35), pos2(c.x + r * 0.82, c.y + r * 0.35)],
                    stroke,
                );
                p.line_segment(
                    [pos2(c.x + r * 0.82, c.y - r * 0.35), pos2(c.x + r * 0.25, c.y + r * 0.35)],
                    stroke,
                );
            } else {
                p.line_segment(
                    [pos2(c.x + r * 0.28, c.y - r * 0.38), pos2(c.x + r * 0.28, c.y + r * 0.38)],
                    stroke,
                );
                if level > 0.45 {
                    p.line_segment(
                        [pos2(c.x + r * 0.68, c.y - r * 0.62), pos2(c.x + r * 0.68, c.y + r * 0.62)],
                        stroke,
                    );
                }
            }
        }
        Icon::Search => {
            let center = pos2(c.x - r * 0.15, c.y - r * 0.15);
            p.circle_stroke(center, r * 0.58, stroke);
            p.line_segment(
                [
                    pos2(center.x + r * 0.42, center.y + r * 0.42),
                    pos2(c.x + r * 0.82, c.y + r * 0.82),
                ],
                stroke,
            );
        }
        Icon::Home => {
            let roof = vec![
                pos2(c.x, c.y - r * 0.8),
                pos2(c.x - r * 0.85, c.y - r * 0.05),
                pos2(c.x + r * 0.85, c.y - r * 0.05),
            ];
            p.add(egui::Shape::closed_line(roof, stroke));
            let body = Rect::from_min_max(
                pos2(c.x - r * 0.6, c.y - r * 0.05),
                pos2(c.x + r * 0.6, c.y + r * 0.78),
            );
            p.rect_stroke(body, 1.5, stroke, egui::StrokeKind::Middle);
        }
        Icon::Folder => {
            let body = Rect::from_min_max(
                pos2(c.x - r * 0.82, c.y - r * 0.45),
                pos2(c.x + r * 0.82, c.y + r * 0.65),
            );
            p.rect_stroke(body, 2.0, stroke, egui::StrokeKind::Middle);
            p.line_segment(
                [pos2(c.x - r * 0.78, c.y - r * 0.45), pos2(c.x - r * 0.25, c.y - r * 0.7)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x - r * 0.25, c.y - r * 0.7), pos2(c.x + r * 0.08, c.y - r * 0.45)],
                stroke,
            );
        }
        Icon::Lyrics => {
            for (i, w) in [0.75_f32, 0.55, 0.82].iter().enumerate() {
                let y = c.y + (i as f32 - 1.0) * r * 0.52;
                p.line_segment([pos2(c.x - r * 0.78, y), pos2(c.x + r * w, y)], stroke);
            }
        }
        Icon::Queue => {
            for i in 0..3 {
                let y = c.y + (i as f32 - 1.0) * r * 0.5;
                p.circle_filled(pos2(c.x - r * 0.72, y), r * 0.14, color);
                p.line_segment([pos2(c.x - r * 0.35, y), pos2(c.x + r * 0.82, y)], stroke);
            }
        }
        Icon::Settings => {
            p.circle_stroke(c, r * 0.55, stroke);
            p.circle_filled(c, r * 0.22, color);
            for i in 0..6 {
                let a = i as f32 * std::f32::consts::TAU / 6.0;
                let p0 = pos2(c.x + a.cos() * r * 0.55, c.y + a.sin() * r * 0.55);
                let p1 = pos2(c.x + a.cos() * r * 0.88, c.y + a.sin() * r * 0.88);
                p.line_segment([p0, p1], stroke);
            }
        }
        Icon::Sliders => {
            for (i, knob) in [-0.25_f32, 0.32, -0.1].iter().enumerate() {
                let x = c.x + (i as f32 - 1.0) * r * 0.62;
                p.line_segment([pos2(x, c.y - r * 0.75), pos2(x, c.y + r * 0.75)], stroke);
                p.circle_filled(pos2(x, c.y + knob * r), r * 0.24, color);
            }
        }
        Icon::Devices => {
            let screen = Rect::from_min_max(
                pos2(c.x - r * 0.82, c.y - r * 0.62),
                pos2(c.x + r * 0.82, c.y + r * 0.32),
            );
            p.rect_stroke(screen, 2.0, stroke, egui::StrokeKind::Middle);
            p.line_segment(
                [pos2(c.x - r * 0.45, c.y + r * 0.68), pos2(c.x + r * 0.45, c.y + r * 0.68)],
                stroke,
            );
            p.line_segment([pos2(c.x, c.y + r * 0.32), pos2(c.x, c.y + r * 0.68)], stroke);
        }
        Icon::SidebarToggle => {
            let outer = Rect::from_center_size(c, vec2(r * 1.65, r * 1.35));
            p.rect_stroke(outer, 2.5, stroke, egui::StrokeKind::Middle);
            let split_x = outer.left() + outer.width() * 0.35;
            p.line_segment([pos2(split_x, outer.top()), pos2(split_x, outer.bottom())], stroke);
        }
        Icon::Wave => {
            // Smooth triple-pulse audio wave emblem for "Моя волна"
            let pts: Vec<egui::Pos2> = (-8..=8)
                .map(|i| {
                    let t = i as f32 / 8.0;
                    let x = c.x + t * r * 0.92;
                    let env = (1.0 - t * t).max(0.0);
                    let y = c.y - (t * std::f32::consts::PI * 2.0).sin() * r * 0.72 * env;
                    pos2(x, y)
                })
                .collect();
            p.add(egui::Shape::line(pts, stroke));
        }
        Icon::ThumbsDown => {
            let fist = Rect::from_min_max(
                pos2(c.x - r * 0.75, c.y - r * 0.65),
                pos2(c.x + r * 0.35, c.y + r * 0.2),
            );
            p.rect_stroke(fist, 2.0, stroke, egui::StrokeKind::Middle);
            p.line_segment(
                [pos2(c.x - r * 0.15, c.y + r * 0.2), pos2(c.x - r * 0.35, c.y + r * 0.8)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x + r * 0.62, c.y - r * 0.62), pos2(c.x + r * 0.62, c.y + r * 0.22)],
                stroke,
            );
        }
        Icon::MusicNote => {
            p.circle_filled(pos2(c.x - r * 0.3, c.y + r * 0.45), r * 0.28, color);
            p.circle_filled(pos2(c.x + r * 0.42, c.y + r * 0.3), r * 0.28, color);
            p.line_segment(
                [pos2(c.x - r * 0.08, c.y + r * 0.42), pos2(c.x - r * 0.08, c.y - r * 0.65)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x + r * 0.64, c.y + r * 0.28), pos2(c.x + r * 0.64, c.y - r * 0.8)],
                stroke,
            );
            p.line_segment(
                [pos2(c.x - r * 0.08, c.y - r * 0.65), pos2(c.x + r * 0.64, c.y - r * 0.8)],
                stroke,
            );
        }
    }
}

pub fn icon_button(
    ui: &mut Ui,
    size: f32,
    icon: Icon,
    color: Color32,
    tooltip: &str,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, 6.0, Color32::from_rgba_unmultiplied(255, 255, 255, 18));
        }
        let icon_color = if resp.hovered() {
            Color32::from_rgb(255, 255, 255)
        } else {
            color
        };
        draw_icon(ui, rect.shrink(size * 0.16), icon, icon_color);
    }
    resp.on_hover_text(tooltip)
}

pub fn placeholder_art(ui: &Ui, rect: Rect, color: Color32) {
    ui.painter().rect_filled(rect, 6.0, color);
    draw_icon(
        ui,
        Rect::from_center_size(rect.center(), vec2(rect.width() * 0.45, rect.height() * 0.45)),
        Icon::MusicNote,
        Color32::from_rgba_unmultiplied(255, 255, 255, 90),
    );
}

/// Draws a crisp rounded Spotik brand emblem for the sidebar header.
pub fn draw_brand_badge(ui: &Ui, rect: Rect, accent: Color32) {
    let p = ui.painter();
    p.rect_filled(rect, 6.0, Color32::from_rgb(20, 22, 26));
    p.rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 110)),
        egui::StrokeKind::Inside,
    );
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.34;
    for (dy, span, w) in [(-0.28_f32, 0.92_f32, 1.8_f32), (0.04, 0.78, 1.6), (0.34, 0.62, 1.4)] {
        let pts: Vec<egui::Pos2> = (-5..=5)
            .map(|i| {
                let t = i as f32 / 5.0;
                let x = c.x + t * r * span;
                let y = c.y + dy * r + (t * t) * r * 0.24;
                pos2(x, y)
            })
            .collect();
        p.add(egui::Shape::line(pts, Stroke::new(w, accent)));
    }
}
