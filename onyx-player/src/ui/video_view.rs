//! The video stage: picture, letterboxing, subtitles and the audio placeholder.

use egui::{Align2, Color32, Pos2, Rect, Sense, Vec2};

use crate::app::OnyxApp;
use crate::config::ZoomMode;

use super::STAGE;

pub fn show(app: &mut OnyxApp, ui: &mut egui::Ui) {
    let rect = ui.available_rect_before_wrap();
    if rect.width() < 2.0 || rect.height() < 2.0 {
        return;
    }
    let response = ui.allocate_rect(rect, Sense::click());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, STAGE);

    match app.video_texture() {
        Some((texture, vw, vh)) => {
            let dest = fit(rect, vw, vh, app.settings.zoom);
            painter.image(
                texture,
                dest,
                Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            draw_subtitles(app, &painter, dest);
        }
        None => placeholder(app, &painter, rect),
    }

    // Interaction: click toggles playback, double click switches fullscreen.
    // `double_clicked` also reports a single click in the same frame, so it is
    // checked first.
    if response.double_clicked() {
        app.toggle_fullscreen(ui.ctx());
    } else if response.clicked() {
        app.toggle_play();
    }

    // Wheel over the picture adjusts the volume, matching the reference player.
    if response.hovered() {
        let scroll = ui.ctx().input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.1 {
            app.nudge_volume(scroll.signum() * 0.03);
        }
    }
}

/// Compute where the picture goes inside `area` for a given zoom mode.
pub fn fit(area: Rect, vw: usize, vh: usize, mode: ZoomMode) -> Rect {
    let (fw, fh) = (vw as f32, vh as f32);
    if fw <= 0.0 || fh <= 0.0 {
        return area;
    }
    match mode {
        ZoomMode::Stretch => area,
        ZoomMode::Fit => {
            let s = (area.width() / fw).min(area.height() / fh);
            Rect::from_center_size(area.center(), Vec2::new(fw * s, fh * s))
        }
        ZoomMode::Crop => {
            let s = (area.width() / fw).max(area.height() / fh);
            Rect::from_center_size(area.center(), Vec2::new(fw * s, fh * s))
        }
        ZoomMode::Original => Rect::from_center_size(
            area.center(),
            Vec2::new(fw.min(area.width()), fh.min(area.height())),
        ),
    }
}

/// Paint the active subtitle cue, honouring alignment and `\pos`.
fn draw_subtitles(app: &OnyxApp, painter: &egui::Painter, dest: Rect) {
    if !app.settings.subtitle_visible {
        return;
    }
    let Some(track) = app.current_track() else {
        return;
    };
    // Positive delay means "show later", so look up an earlier media time.
    let ms = (app.position_secs() * 1000.0) as i64 - app.settings.subtitle_delay_ms as i64;
    let Some(cue) = track.active_at(ms) else {
        return;
    };

    let base = (dest.height() * 0.048).clamp(11.0, 64.0)
        * app.settings.subtitle_font_scale
        * cue.font_scale;
    let font = egui::FontId::proportional(base);
    let margin = dest.height() * 0.045;

    let (mut x, mut y, anchor) = {
        let h = cue.align.h_fraction();
        let v = cue.align.v_fraction();
        let x = dest.left() + margin + h * (dest.width() - 2.0 * margin);
        let y = match v {
            0.0 => dest.top() + margin,
            1.0 => dest.bottom() - margin,
            _ => dest.center().y,
        };
        let anchor = match (h, v) {
            (0.0, 0.0) => Align2::LEFT_TOP,
            (0.5, 0.0) => Align2::CENTER_TOP,
            (1.0, 0.0) => Align2::RIGHT_TOP,
            (0.0, 0.5) => Align2::LEFT_CENTER,
            (0.5, 0.5) => Align2::CENTER_CENTER,
            (1.0, 0.5) => Align2::RIGHT_CENTER,
            (0.0, _) => Align2::LEFT_BOTTOM,
            (0.5, _) => Align2::CENTER_BOTTOM,
            _ => Align2::RIGHT_BOTTOM,
        };
        (x, y, anchor)
    };

    // Absolute ASS positioning: script pixels mapped onto the video rect.
    if let Some((px, py)) = cue.pos {
        let (rw, rh) = track.play_res;
        if rw > 0.0 && rh > 0.0 {
            x = dest.left() + (px / rw) * dest.width();
            y = dest.top() + (py / rh) * dest.height();
        }
    }

    let color = match cue.color {
        Some([r, g, b]) => Color32::from_rgb(r, g, b),
        None => Color32::WHITE,
    };
    let pos = Pos2::new(x, y);

    // Cheap outline: four offset copies in black, then the real text. This is
    // what makes subtitles readable over bright scenes without a background box.
    let outline = Color32::from_black_alpha(210);
    let d = (base * 0.055).max(1.0);
    for (dx, dy) in [(-d, 0.0), (d, 0.0), (0.0, -d), (0.0, d)] {
        painter.text(
            pos + Vec2::new(dx, dy),
            anchor,
            &cue.text,
            font.clone(),
            outline,
        );
    }
    painter.text(pos, anchor, &cue.text, font.clone(), color);

    // Bold is simulated by a one-pixel double strike: egui's default font stack
    // has no separate weight axis.
    if cue.bold {
        painter.text(pos + Vec2::new(0.8, 0.0), anchor, &cue.text, font, color);
    }
}

/// Shown when the file has no video stream (or nothing is loaded yet).
fn placeholder(app: &OnyxApp, painter: &egui::Painter, rect: Rect) {
    let cx = rect.center().x;
    if app.has_media() {
        // Audio-only: a breathing bar-graph gives the window some life.
        let t = painter.ctx().input(|i| i.time) as f32;
        let bars = 28;
        let bw = (rect.width() * 0.5) / bars as f32;
        let base_y = rect.center().y + 20.0;
        for i in 0..bars {
            let phase = i as f32 * 0.55;
            let amp = (t * 2.6 + phase).sin().abs() * (t * 1.7 + phase * 0.7).cos().abs();
            let h = 8.0 + amp * rect.height() * 0.16;
            let x = rect.center().x - (bars as f32 * bw) * 0.5 + i as f32 * bw;
            let bar =
                Rect::from_min_size(Pos2::new(x + bw * 0.15, base_y - h), Vec2::new(bw * 0.7, h));
            painter.rect_filled(bar, 1.5, super::ACCENT.gamma_multiply(0.75));
        }
        painter.text(
            Pos2::new(cx, rect.center().y - rect.height() * 0.10),
            Align2::CENTER_CENTER,
            app.title_text(),
            egui::FontId::proportional(20.0),
            Color32::from_gray(235),
        );
        painter.text(
            Pos2::new(cx, rect.center().y - rect.height() * 0.10 + 30.0),
            Align2::CENTER_CENTER,
            app.info_summary(),
            egui::FontId::proportional(12.5),
            Color32::from_gray(150),
        );
        return;
    }

    painter.text(
        Pos2::new(cx, rect.center().y - 16.0),
        Align2::CENTER_CENTER,
        "Onyx 播放器",
        egui::FontId::proportional(24.0),
        Color32::from_gray(200),
    );
    painter.text(
        Pos2::new(cx, rect.center().y + 18.0),
        Align2::CENTER_CENTER,
        "把文件拖到这里，或按 Ctrl+O 打开",
        egui::FontId::proportional(13.5),
        Color32::from_gray(130),
    );
}
