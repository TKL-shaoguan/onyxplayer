//! Transport / panel icons drawn from geometric primitives.
//!
//! Rationale: icon fonts would add a binary dependency and a licence to track,
//! and text glyphs (▶ ⏸) depend on the system emoji font being present. These
//! shapes are computed at paint time, scale crisply with the UI zoom and are
//! covered by this project's own MIT/Apache-2.0 licence — nothing to attribute.

use egui::{Color32, Pos2, Rect, Response, Shape, Stroke, StrokeKind, Vec2};

/// Every icon the player uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Play,
    Pause,
    Stop,
    Prev,
    Next,
    Volume,
    Mute,
    Fullscreen,
    FullscreenExit,
    Playlist,
    Settings,
    Subtitle,
    Camera,
    Loop,
    Folder,
}

/// Paint `icon` centred in `rect`, scaled to fit.
pub fn paint(painter: &egui::Painter, rect: Rect, color: Color32, icon: Icon) {
    // Work in a square box slightly smaller than the button rect.
    let side = rect.width().min(rect.height());
    let box_rect = Rect::from_center_size(rect.center(), Vec2::splat(side * 0.62));
    let c = box_rect.center();
    let w = box_rect.width();
    let h = box_rect.height();
    let stroke = Stroke::new((side * 0.075).clamp(1.0, 2.4), color);
    let filled = |pts: Vec<Pos2>| Shape::convex_polygon(pts, color, Stroke::NONE);

    match icon {
        Icon::Play => {
            painter.add(filled(vec![
                Pos2::new(c.x - w * 0.34, c.y - h * 0.48),
                Pos2::new(c.x - w * 0.34, c.y + h * 0.48),
                Pos2::new(c.x + w * 0.46, c.y),
            ]));
        }
        Icon::Pause => {
            let bw = w * 0.17;
            for dx in [-w * 0.22, w * 0.06] {
                let r = Rect::from_min_size(
                    Pos2::new(c.x + dx, c.y - h * 0.46),
                    Vec2::new(bw, h * 0.92),
                );
                painter.rect_filled(r, 1.0, color);
            }
        }
        Icon::Stop => {
            let r = Rect::from_center_size(c, Vec2::new(w * 0.78, h * 0.78));
            painter.rect_filled(r, 1.5, color);
        }
        Icon::Prev | Icon::Next => {
            let dir = if icon == Icon::Next { 1.0 } else { -1.0 };
            // Triangle pointing in `dir`, plus a bar on the leading edge.
            let tip_x = c.x + dir * w * 0.42;
            let back_x = c.x - dir * w * 0.06;
            let pts = vec![
                Pos2::new(back_x, c.y - h * 0.44),
                Pos2::new(back_x, c.y + h * 0.44),
                Pos2::new(tip_x, c.y),
            ];
            painter.add(filled(if dir > 0.0 {
                pts
            } else {
                pts.into_iter().rev().collect()
            }));
            let bar = Rect::from_center_size(
                Pos2::new(c.x + dir * w * 0.47, c.y),
                Vec2::new(w * 0.12, h * 0.88),
            );
            painter.rect_filled(bar, 1.0, color);
        }
        Icon::Volume | Icon::Mute => {
            // Speaker body: rectangle plus a cone.
            let body = Rect::from_center_size(
                Pos2::new(c.x - w * 0.30, c.y),
                Vec2::new(w * 0.22, h * 0.40),
            );
            painter.rect_filled(body, 1.0, color);
            painter.add(filled(vec![
                Pos2::new(c.x - w * 0.20, c.y - h * 0.20),
                Pos2::new(c.x - w * 0.02, c.y - h * 0.48),
                Pos2::new(c.x - w * 0.02, c.y + h * 0.48),
                Pos2::new(c.x - w * 0.20, c.y + h * 0.20),
            ]));
            if icon == Icon::Volume {
                // Two arcs approximated by sampled points.
                for (radius, span) in [(0.42f32, 0.85f32), (0.62, 0.75)] {
                    let mut pts = Vec::with_capacity(9);
                    for i in 0..=8 {
                        let t = i as f32 / 8.0;
                        let a = -span + 2.0 * span * t;
                        pts.push(Pos2::new(
                            c.x + w * 0.02 + (w * radius) * a.cos(),
                            c.y + (h * radius) * a.sin(),
                        ));
                    }
                    painter.add(Shape::line(pts, stroke));
                }
            } else {
                let d = w * 0.26;
                painter.line_segment(
                    [
                        Pos2::new(c.x + w * 0.14, c.y - d),
                        Pos2::new(c.x + w * 0.14 + 2.0 * d, c.y + d),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x + w * 0.14 + 2.0 * d, c.y - d),
                        Pos2::new(c.x + w * 0.14, c.y + d),
                    ],
                    stroke,
                );
            }
        }
        Icon::Fullscreen | Icon::FullscreenExit => {
            // Four corner brackets; `FullscreenExit` points inwards.
            let arm = w * 0.34;
            let inset = if icon == Icon::Fullscreen {
                0.0
            } else {
                w * 0.20
            };
            let outer = w * 0.46;
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let corner = Pos2::new(c.x + sx * (outer - inset), c.y + sy * (outer - inset));
                let away = if icon == Icon::Fullscreen { -1.0 } else { 1.0 };
                painter.line_segment(
                    [corner, Pos2::new(corner.x + sx * arm * away, corner.y)],
                    stroke,
                );
                painter.line_segment(
                    [corner, Pos2::new(corner.x, corner.y + sy * arm * away)],
                    stroke,
                );
            }
        }
        Icon::Playlist => {
            for (i, dy) in [-h * 0.34, 0.0, h * 0.34].iter().enumerate() {
                let y = c.y + dy;
                let dash = if i == 2 { 0.16 } else { 0.0 };
                painter.circle_filled(Pos2::new(c.x - w * 0.42, y), w * 0.055, color);
                painter.line_segment(
                    [
                        Pos2::new(c.x - w * 0.26 + w * dash, y),
                        Pos2::new(c.x + w * 0.44, y),
                    ],
                    stroke,
                );
            }
        }
        Icon::Settings => {
            // Three sliders — reads as "settings" without a gear's many segments.
            for (i, dy) in [-h * 0.32, 0.0, h * 0.32].iter().enumerate() {
                let y = c.y + dy;
                painter.line_segment(
                    [Pos2::new(c.x - w * 0.44, y), Pos2::new(c.x + w * 0.44, y)],
                    stroke,
                );
                let kx = match i {
                    0 => c.x - w * 0.16,
                    1 => c.x + w * 0.18,
                    _ => c.x - w * 0.02,
                };
                painter.circle_filled(Pos2::new(kx, y), w * 0.10, color);
            }
        }
        Icon::Subtitle => {
            let r = Rect::from_center_size(c, Vec2::new(w * 0.92, h * 0.70));
            painter.rect_stroke(r, 2.0, stroke, StrokeKind::Inside);
            let y = r.center().y + h * 0.12;
            painter.line_segment(
                [
                    Pos2::new(r.left() + w * 0.12, y),
                    Pos2::new(r.center().x - w * 0.04, y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(r.center().x + w * 0.06, y),
                    Pos2::new(r.right() - w * 0.12, y),
                ],
                stroke,
            );
        }
        Icon::Camera => {
            let body = Rect::from_center_size(
                Pos2::new(c.x, c.y + h * 0.10),
                Vec2::new(w * 0.86, h * 0.62),
            );
            painter.rect_stroke(body, 2.5, stroke, StrokeKind::Inside);
            // Viewfinder bump.
            let bump = Rect::from_center_size(
                Pos2::new(c.x - w * 0.18, body.top()),
                Vec2::new(w * 0.30, h * 0.16),
            );
            painter.rect_stroke(bump, 1.5, stroke, StrokeKind::Inside);
            painter.circle_stroke(Pos2::new(c.x, c.y + h * 0.12), w * 0.19, stroke);
        }
        Icon::Loop => {
            let r = w * 0.38;
            let mut pts = Vec::with_capacity(20);
            for i in 0..=18 {
                let t = i as f32 / 18.0;
                // 300 degrees, leaving a gap for the arrow head.
                let a = -0.35 + t * std::f32::consts::TAU * 0.83;
                pts.push(Pos2::new(c.x + r * a.cos(), c.y + r * a.sin()));
            }
            painter.add(Shape::line(pts, stroke));
            let head = Pos2::new(c.x + r * (-0.35f32).cos(), c.y + r * (-0.35f32).sin());
            painter.add(Shape::convex_polygon(
                vec![
                    head,
                    Pos2::new(head.x + w * 0.18, head.y - h * 0.10),
                    Pos2::new(head.x + w * 0.08, head.y + h * 0.16),
                ],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Folder => {
            let back = Rect::from_center_size(
                Pos2::new(c.x, c.y + h * 0.06),
                Vec2::new(w * 0.86, h * 0.60),
            );
            painter.rect_filled(back, 2.0, color.gamma_multiply(0.75));
            let tab = Rect::from_min_size(
                Pos2::new(back.left(), back.top() - h * 0.14),
                Vec2::new(w * 0.38, h * 0.18),
            );
            painter.rect_filled(tab, 2.0, color.gamma_multiply(0.75));
        }
    }
}

/// A borderless icon button with hover highlight and an optional tooltip.
///
/// `active` paints the accent colour (used for toggles such as mute or
/// fullscreen) so state is visible at a glance, like the reference player.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    size: f32,
    active: bool,
    tooltip: impl Into<String>,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.visuals();
        let color = if active {
            super::ACCENT
        } else if response.hovered() {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, 4.0, visuals.widgets.hovered.bg_fill);
        }
        paint(ui.painter(), rect, color, icon);
    }
    let tip = tooltip.into();
    if tip.is_empty() {
        response
    } else {
        response.on_hover_text(tip)
    }
}
