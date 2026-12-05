//! Transient on-screen messages ("音量 65%", "已保存截图 …").
//!
//! The reference player shows these in the middle of the picture; we draw them
//! top-centre so they never cover subtitles.

use egui::{Color32, Context, CornerRadius, FontId, Rect};

use super::ACCENT;

const VISIBLE_SECS: f64 = 1.8;

#[derive(Default)]
pub struct Osd {
    message: Option<String>,
    icon: Option<char>,
    expires_at: f64,
}

impl Osd {
    pub fn new() -> Self {
        Self::default()
    }

    /// Show `text` for [`VISIBLE_SECS`] seconds.
    pub fn show(&mut self, ctx: &Context, text: impl Into<String>) {
        self.message = Some(text.into());
        self.icon = None;
        self.expires_at = ctx.input(|i| i.time) + VISIBLE_SECS;
    }

    /// Same as [`Self::show`], with a leading symbol (e.g. `'⏸'`).
    pub fn show_with_icon(&mut self, ctx: &Context, icon: char, text: impl Into<String>) {
        self.message = Some(text.into());
        self.icon = Some(icon);
        self.expires_at = ctx.input(|i| i.time) + VISIBLE_SECS;
    }

    pub fn is_visible(&self, ctx: &Context) -> bool {
        self.message.is_some() && ctx.input(|i| i.time) < self.expires_at
    }

    pub fn draw(&self, ctx: &Context, screen: Rect) {
        if !self.is_visible(ctx) {
            return;
        }
        let Some(msg) = &self.message else { return };
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("onyx_osd"),
        ));

        let now = ctx.input(|i| i.time);
        // Fade out over the last 400 ms.
        let alpha = (((self.expires_at - now) / 0.4).clamp(0.0, 1.0)) as f32;
        let text = match self.icon {
            Some(c) => format!("{c} {msg}"),
            None => msg.clone(),
        };
        let font = FontId::proportional(15.0);
        let galley = painter.layout_no_wrap(text, font, Color32::WHITE);
        let size = galley.size() + egui::vec2(24.0, 12.0);
        let rect = Rect::from_center_size(
            egui::pos2(screen.center().x, screen.top() + 46.0 + size.y * 0.5),
            size,
        );

        painter.rect_filled(
            rect,
            CornerRadius::from(6),
            Color32::from_black_alpha((190.0 * alpha) as u8),
        );
        painter.rect_stroke(
            rect,
            CornerRadius::from(6),
            egui::Stroke::new(1.0, ACCENT.gamma_multiply(alpha)),
            egui::StrokeKind::Inside,
        );
        painter.galley(
            rect.center() - galley.size() * 0.5,
            galley,
            Color32::WHITE.gamma_multiply(alpha),
        );
    }

    /// Drop the message without waiting for the timer.
    pub fn clear(&mut self) {
        self.message = None;
        self.icon = None;
    }
}
