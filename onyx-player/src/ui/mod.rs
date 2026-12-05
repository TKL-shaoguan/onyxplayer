//! egui front-end: theme, vector icons and the individual panels.
//!
//! The UI is deliberately plain (no custom shaders, no image assets): every
//! control is drawn from primitives, which keeps startup fast and the binary
//! free of third-party artwork.

pub mod control_bar;
pub mod dialog;
pub mod icons;
pub mod menu;
pub mod osd;
pub mod playlist_panel;
pub mod settings_panel;
pub mod video_view;

use std::sync::Arc;

use egui::{Color32, Context, FontData, FontDefinitions, FontFamily, FontId, TextStyle};

/// Accent colour for the progress bar, active toggles and selections.
pub const ACCENT: Color32 = Color32::from_rgb(0x3B, 0x9E, 0xE8);

/// Background of the video stage (always black, regardless of theme).
pub const STAGE: Color32 = Color32::BLACK;

/// Where we look for a CJK-capable font, in order of preference.
///
/// egui ships Latin-only fonts, so a Chinese UI needs one system font. Only the
/// first face of each collection is used (see [`install`]) — that is enough to
/// render the interface, and avoids guessing the index of a regional variant.
const CJK_FONTS: &[&str] = &[
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJKsc-Regular.otf",
    "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
    "/usr/share/fonts/truetype/arphic/uming.ttc",
    "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
];

/// Install the dark theme and a CJK fallback font.
///
/// Called once at startup; doing it here instead of at every frame keeps the
/// first paint cheap.
pub fn install(ctx: &Context) {
    ctx.set_theme(egui::ThemePreference::Dark);

    let mut style = (*ctx.global_style()).clone();
    style.spacing.item_spacing = egui::vec2(6.0, 5.0);
    style.spacing.button_padding = egui::vec2(8.0, 4.0);
    style.spacing.slider_width = 130.0;
    style.visuals = egui::Visuals::dark();
    style.visuals.panel_fill = Color32::from_rgb(0x1B, 0x1D, 0x21);
    style.visuals.window_fill = Color32::from_rgb(0x1B, 0x1D, 0x21);
    style.visuals.extreme_bg_color = Color32::from_rgb(0x11, 0x12, 0x15);
    style.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.45);
    style.visuals.hyperlink_color = ACCENT;
    style
        .text_styles
        .insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(13.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );
    ctx.set_global_style(style);

    install_cjk_font(ctx);
}

/// Append a system CJK font to both font families so mixed text renders.
fn install_cjk_font(ctx: &Context) {
    let Some((path, bytes)) = CJK_FONTS.iter().find_map(|p| {
        // A variable-font collection is several megabytes; a missing or tiny
        // file means the candidate is unusable.
        std::fs::read(p)
            .ok()
            .filter(|b| b.len() > 512 * 1024)
            .map(|b| (*p, b))
    }) else {
        log::warn!("未找到中文字体，界面中的中文可能显示为方块；请安装 fonts-noto-cjk");
        return;
    };

    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "cjk".to_owned(),
        Arc::new(FontData::from_blob(Arc::new(bytes), 0)),
    );
    // Appended (not inserted at 0) so Latin text keeps egui's own metrics and
    // only the missing glyphs fall through to the CJK face.
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .push("cjk".to_owned());
    }
    ctx.set_fonts(fonts);
    log::info!("使用中文字体: {path}");
}

/// `HH:MM:SS` for the OSD and the position labels.
pub fn format_time(secs: f64) -> String {
    let total = if secs.is_finite() && secs > 0.0 {
        secs as u64
    } else {
        0
    };
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Very short form used in the playlist ("3:07").
pub fn format_duration(secs: Option<f64>) -> String {
    match secs {
        Some(s) if s > 0.0 => format_time(s),
        _ => "--:--".to_string(),
    }
}
