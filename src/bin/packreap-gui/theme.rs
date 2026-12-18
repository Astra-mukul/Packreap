use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Margin,
    Shadow, Stroke, TextStyle, Theme, ThemePreference, Vec2,
};

pub const BG: Color32 = Color32::from_rgb(0xF7, 0xF8, 0xFA);
pub const SURFACE: Color32 = Color32::WHITE;
pub const SURFACE_SOFT: Color32 = Color32::from_rgb(0xF3, 0xF5, 0xF8);
pub const BORDER: Color32 = Color32::from_rgb(0xE2, 0xE7, 0xED);
pub const TEXT: Color32 = Color32::from_rgb(0x11, 0x18, 0x27);
pub const MUTED: Color32 = Color32::from_rgb(0x6B, 0x72, 0x80);
pub const FAINT: Color32 = Color32::from_rgb(0x98, 0xA0, 0xAE);
pub const ACCENT: Color32 = Color32::from_rgb(0x0F, 0x76, 0x6E);
pub const ACCENT_HOVER: Color32 = Color32::from_rgb(0x0B, 0x63, 0x5C);
pub const ACCENT_PRESSED: Color32 = Color32::from_rgb(0x09, 0x54, 0x4E);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0xE3, 0xF3, 0xF1);
pub const SUCCESS: Color32 = Color32::from_rgb(0x15, 0x80, 0x3D);
pub const SUCCESS_SOFT: Color32 = Color32::from_rgb(0xDC, 0xFC, 0xE7);
pub const WARN: Color32 = Color32::from_rgb(0xB4, 0x53, 0x09);
pub const WARN_SOFT: Color32 = Color32::from_rgb(0xFE, 0xF3, 0xC7);
pub const ERROR: Color32 = Color32::from_rgb(0xB9, 0x1C, 0x1C);
pub const ERROR_SOFT: Color32 = Color32::from_rgb(0xFE, 0xE2, 0xE2);

const BOLD_FAMILY: &str = "packreap_bold";

pub fn bold_family() -> FontFamily {
    FontFamily::Name(Arc::from(BOLD_FAMILY))
}

pub fn font_bold(size: f32) -> FontId {
    FontId::new(size, bold_family())
}

pub fn font_regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn card_shadow() -> Shadow {
    Shadow {
        offset: [0, 2],
        blur: 8,
        spread: 0,
        color: Color32::from_black_alpha(12),
    }
}

pub fn top_frame() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .inner_margin(Margin::symmetric(22, 12))
}

pub fn side_frame() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .inner_margin(Margin::symmetric(14, 16))
}

pub fn central_frame() -> Frame {
    Frame::new().fill(BG).inner_margin(Margin::same(24))
}

/// Load Segoe UI when it is available (Windows) and register a bold family that
/// falls back to the default egui fonts on other platforms.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let default_proportional = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe_ui".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".to_owned());
    }

    let mut bold_family_fonts = Vec::new();
    if let Ok(bytes) = std::fs::read(r"C:\Windows\Fonts\segoeuib.ttf") {
        fonts.font_data.insert(
            "segoe_ui_bold".to_owned(),
            Arc::new(FontData::from_owned(bytes)),
        );
        bold_family_fonts.push("segoe_ui_bold".to_owned());
    }
    if fonts.font_data.contains_key("segoe_ui") {
        bold_family_fonts.push("segoe_ui".to_owned());
    }
    bold_family_fonts.extend(default_proportional);
    fonts.families.insert(bold_family(), bold_family_fonts);

    ctx.set_fonts(fonts);
}

fn light_visuals() -> egui::Visuals {
    let mut visuals = egui::Visuals::light();
    visuals.dark_mode = false;
    visuals.panel_fill = BG;
    visuals.window_fill = SURFACE;
    visuals.window_stroke = Stroke::new(1.0, BORDER);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.window_shadow = card_shadow();
    visuals.popup_shadow = card_shadow();
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.extreme_bg_color = SURFACE_SOFT;
    visuals.text_edit_bg_color = Some(SURFACE);
    visuals.faint_bg_color = SURFACE_SOFT;
    visuals.hyperlink_color = ACCENT;
    visuals.warn_fg_color = WARN;
    visuals.error_fg_color = ERROR;
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0, TEXT);

    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.weak_bg_fill = SURFACE;
    visuals.widgets.inactive.bg_fill = SURFACE_SOFT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    // Muted slate keeps default widget glyphs readable and gives floating
    // scroll handles a soft grey that turns teal on hover.
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(0x8A, 0x96, 0xA8));
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.weak_bg_fill = ACCENT_SOFT;
    visuals.widgets.hovered.bg_fill = ACCENT_SOFT;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.weak_bg_fill = ACCENT;
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    visuals.widgets.open = visuals.widgets.hovered;

    visuals
}

pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_theme(ThemePreference::Light);

    let mut style = (*ctx.style_of(Theme::Light)).clone();
    style.visuals = light_visuals();
    style.spacing.item_spacing = Vec2::new(10.0, 10.0);
    style.spacing.button_padding = Vec2::new(14.0, 8.0);
    style.spacing.interact_size.y = 34.0;
    style.spacing.window_margin = Margin::same(16);
    style.spacing.menu_margin = Margin::same(8);

    // Slim floating scroll bars: a faint pill hints at more content, darkens
    // while the pointer is over the scroll area, and turns teal on direct hover.
    let mut scroll = egui::style::ScrollStyle::floating();
    scroll.bar_width = 8.0;
    scroll.floating_width = 5.0;
    scroll.floating_allocated_width = 7.0;
    scroll.foreground_color = true;
    scroll.dormant_background_opacity = 0.0;
    scroll.active_background_opacity = 0.0;
    scroll.interact_background_opacity = 0.12;
    scroll.dormant_handle_opacity = 0.5;
    scroll.active_handle_opacity = 0.75;
    scroll.interact_handle_opacity = 1.0;
    style.spacing.scroll = scroll;

    style.animation_time = 0.12;
    style.text_styles = [
        (TextStyle::Small, font_regular(11.0)),
        (TextStyle::Body, font_regular(14.0)),
        (TextStyle::Button, font_regular(14.0)),
        (TextStyle::Heading, font_bold(24.0)),
        (
            TextStyle::Monospace,
            FontId::new(13.0, FontFamily::Monospace),
        ),
    ]
    .into();

    ctx.set_style_of(Theme::Light, style.clone());
    ctx.set_style_of(Theme::Dark, style);
}
