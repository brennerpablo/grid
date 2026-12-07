//! Colors and egui style. Dark, in the spirit of Sublime's "Mariana".

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Stroke, TextStyle};

use crate::data::Kind;

pub const CHROME: Color32 = Color32::from_rgb(0x15, 0x18, 0x1c);
pub const BG: Color32 = Color32::from_rgb(0x1c, 0x20, 0x25);
pub const BG_ALT: Color32 = Color32::from_rgb(0x20, 0x24, 0x2a);
pub const HEADER_BG: Color32 = Color32::from_rgb(0x18, 0x1b, 0x20);
pub const FROZEN_BG: Color32 = Color32::from_rgb(0x25, 0x2a, 0x32);
pub const PANEL: Color32 = Color32::from_rgb(0x1f, 0x23, 0x29);
pub const INPUT_BG: Color32 = Color32::from_rgb(0x12, 0x14, 0x18);
pub const HOVER: Color32 = Color32::from_rgb(0x26, 0x2b, 0x33);
pub const TAB_ACTIVE: Color32 = Color32::from_rgb(0x1c, 0x20, 0x25);
pub const CHIP_ON: Color32 = Color32::from_rgb(0x2a, 0x3f, 0x55);
pub const CHIP_ON_HOT: Color32 = Color32::from_rgb(0x33, 0x4c, 0x66);

pub const LINE: Color32 = Color32::from_rgb(0x29, 0x2e, 0x35);
pub const LINE_STRONG: Color32 = Color32::from_rgb(0x3a, 0x41, 0x4b);

pub const TEXT: Color32 = Color32::from_rgb(0xd6, 0xdc, 0xe4);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x82, 0x8c, 0x99);
pub const TEXT_FAINT: Color32 = Color32::from_rgb(0x4f, 0x57, 0x62);
/// Row numbers of a filtered or sorted view (they skip and jump around).
pub const ROWNUM_VIEW: Color32 = Color32::from_rgb(0x4d, 0x6e, 0x91);

pub const ACCENT: Color32 = Color32::from_rgb(0x66, 0x99, 0xcc);
pub const NUMBER: Color32 = Color32::from_rgb(0xf9, 0xae, 0x58);
pub const BOOL: Color32 = Color32::from_rgb(0xc6, 0x95, 0xc6);
pub const DATE: Color32 = Color32::from_rgb(0x5f, 0xb4, 0xb4);
pub const ERROR: Color32 = Color32::from_rgb(0xec, 0x5f, 0x66);

// Translucent fills (premultiplied alpha).
pub const SEL_BG: Color32 = Color32::from_rgba_premultiplied(0x14, 0x1f, 0x29, 0x33);
pub const CUR_ROW_BG: Color32 = Color32::from_rgba_premultiplied(0x06, 0x07, 0x08, 0x0c);
pub const MATCH_BG: Color32 = Color32::from_rgba_premultiplied(0x3e, 0x2b, 0x16, 0x40);
pub const MATCH_CUR_BG: Color32 = Color32::from_rgba_premultiplied(0x7c, 0x57, 0x2c, 0x80);
pub const SCROLL_THUMB: Color32 = Color32::from_rgba_premultiplied(0x1c, 0x1c, 0x1c, 0x1c);
pub const SCROLL_THUMB_HOT: Color32 = Color32::from_rgba_premultiplied(0x38, 0x38, 0x38, 0x38);
/// The share of a value in the column menu's list.
pub const VALUE_BAR: Color32 = Color32::from_rgba_premultiplied(0x0a, 0x0e, 0x13, 0x18);
pub const DROP_VEIL: Color32 = Color32::from_rgba_premultiplied(0x0a, 0x0f, 0x14, 0xc0);

pub fn kind_color(kind: Kind) -> Color32 {
    match kind {
        Kind::Number => NUMBER,
        Kind::Bool => BOOL,
        Kind::Date => DATE,
        Kind::Error => ERROR,
        Kind::Empty | Kind::Text => TEXT,
    }
}

/// Loads San Francisco from the system when available (we never ship it).
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut add = |name: &str, path: &str, family: FontFamily| {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.to_owned(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
            fonts.families.entry(family).or_default().insert(0, name.to_owned());
        }
    };
    add("sf-mono", "/System/Library/Fonts/SFNSMono.ttf", FontFamily::Monospace);
    add("sf", "/System/Library/Fonts/SFNS.ttf", FontFamily::Proportional);
    ctx.set_fonts(fonts);
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Body, FontId::proportional(13.0)),
            (TextStyle::Button, FontId::proportional(13.0)),
            (TextStyle::Heading, FontId::proportional(20.0)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 4.0);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);

        let v = &mut style.visuals;
        v.dark_mode = true;
        v.panel_fill = CHROME;
        v.window_fill = PANEL;
        v.extreme_bg_color = INPUT_BG;
        v.faint_bg_color = BG_ALT;
        v.override_text_color = Some(TEXT);
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = Color32::from_rgb(0x2c, 0x45, 0x5e);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.window_stroke = Stroke::new(1.0, LINE_STRONG);
        v.window_corner_radius = CornerRadius::same(8);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        v.widgets.inactive.weak_bg_fill = HOVER;
        v.widgets.inactive.bg_fill = HOVER;
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x2e, 0x34, 0x3d);
        v.widgets.hovered.bg_fill = Color32::from_rgb(0x2e, 0x34, 0x3d);
        v.widgets.active.weak_bg_fill = Color32::from_rgb(0x36, 0x3d, 0x47);
        v.text_cursor.stroke = Stroke::new(2.0, ACCENT);
    });
}
