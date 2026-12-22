//! All colors, sizes and icons in one place. Change values here to restyle the app.

use eframe::egui::{self, Color32, FontData, FontDefinitions, FontFamily, Stroke};
use std::{path::PathBuf, sync::Arc};

/// Default accent: gem blue. The user can pick another color (`Config::accent`); read it with `accent`.
pub const DEFAULT_ACCENT: [u8; 3] = [30, 170, 215];
pub const BG: Color32 = Color32::from_rgb(18, 18, 18);
pub const PANEL: Color32 = Color32::from_rgb(24, 24, 24);
/// Hovered or selected surfaces, input boxes.
pub const RAISED: Color32 = Color32::from_rgb(38, 38, 38);
pub const TEXT: Color32 = Color32::from_rgb(242, 242, 242);
pub const TEXT_DIM: Color32 = Color32::from_rgb(160, 160, 160);

pub const ROW_HEIGHT: f32 = 46.0;
pub const ROW_ART: f32 = 38.0;
pub const BAR_ART: f32 = 50.0;

// Icons: Phosphor (https://phosphoricons.com, MIT). Only the icons listed here are
// embedded in the exe. To add one: put its name in the list, then use `icon::NAME`.
egui_phosphor::subset! {
    pub mod icons {
        use regular::{
            MAGNIFYING_GLASS, HEART, VINYL_RECORD, PLAYLIST, PLAY, PAUSE, SKIP_BACK,
            SKIP_FORWARD, SHUFFLE, REPEAT, REPEAT_ONCE, SPEAKER_HIGH, QUEUE, SORT_ASCENDING,
            SORT_DESCENDING, ARROWS_DOWN_UP, MINUS, PLUS, SIGN_OUT, X, TEXT_AA, SPARKLE,
            MOON, LINK, CHART_BAR, SLIDERS_HORIZONTAL, EYE, EYE_SLASH, ARROW_SQUARE_OUT,
        };
        // Filled versions, drawn with `icon::filled`.
        use fill::{HEART, SKIP_BACK, SKIP_FORWARD};
    }
}

/// Icon names for text, e.g. `icon::HEART`.
pub mod icon {
    pub use super::icons::regular::*;
    use eframe::egui::{FontFamily, RichText};

    /// The filled version (needs its name in the `fill` list above).
    pub fn filled(icon: &str) -> RichText {
        RichText::new(icon).family(filled_family())
    }
    pub fn filled_family() -> FontFamily {
        super::icons::fill::family()
    }
}

/// Semibold text: titles.
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Segoe UI from Windows (nothing to embed); egui's own font if it's missing.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let dir = PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into())).join("Fonts");
    let mut load = |file: &str| {
        let data = std::fs::read(dir.join(file)).ok()?;
        fonts.font_data.insert(file.into(), Arc::new(FontData::from_owned(data)));
        Some(file.to_string())
    };
    let (regular, semibold) = (load("segoeui.ttf"), load("seguisb.ttf"));
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.splice(0..0, regular);
    icons::regular::add_to_fonts(&mut fonts);
    icons::fill::add_as_family(&mut fonts);
    let mut bold_fonts = fonts.families[&FontFamily::Proportional].clone();
    bold_fonts.splice(0..0, semibold);
    fonts.families.insert(bold(), bold_fonts);
    fonts
}

/// The accent color in use.
pub fn accent(ui: &egui::Ui) -> Color32 {
    ui.visuals().hyperlink_color
}

pub fn apply(ctx: &egui::Context, accent: [u8; 3]) {
    ctx.set_fonts(fonts());

    ctx.set_theme(egui::Theme::Dark); // ignore Windows light mode
    set_accent(ctx, accent);
    // Non-selectable labels so clicks reach the row under them.
    ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
}

/// Colors of all widgets. Call again to change the accent color.
pub fn set_accent(ctx: &egui::Context, [r, g, b]: [u8; 3]) {
    let accent = Color32::from_rgb(r, g, b);
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = BG;
    v.extreme_bg_color = BG;
    v.selection.bg_fill = accent.linear_multiply(0.4);
    v.hyperlink_color = accent;
    v.text_edit_bg_color = Some(RAISED);
    v.widgets.noninteractive.fg_stroke.color = TEXT;
    // Buttons: no background until hovered.
    v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    v.widgets.inactive.fg_stroke.color = TEXT;
    v.widgets.hovered.weak_bg_fill = RAISED;
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    ctx.set_visuals(v);
}
