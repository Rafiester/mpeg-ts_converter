use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle, Vec2,
};
use std::{env, fs, path::PathBuf};

// ── Color Tokens (Atlassian Design System Inspired) ──────────────────────────
pub const BG_APP: Color32 = Color32::from_rgb(0xF4, 0xF5, 0xF7); // #F4F5F7
pub const BG_SURFACE: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF); // #FFFFFF
pub const BG_SURFACE_ALT: Color32 = Color32::from_rgb(0xF7, 0xF8, 0xFA); // #F7F8FA

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0x17, 0x2B, 0x4D); // #172B4D
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0x44, 0x54, 0x6F); // #44546F
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x62, 0x6F, 0x86); // #626F86

pub const BORDER: Color32 = Color32::from_rgb(0xDF, 0xE1, 0xE6); // #DFE1E6
pub const BORDER_HOVER: Color32 = Color32::from_rgb(0xB3, 0xBA, 0xC5); // #B3BAC5
pub const BORDER_SELECTED: Color32 = Color32::from_rgb(0x85, 0xB8, 0xFF); // #85B8FF

pub const PRIMARY: Color32 = Color32::from_rgb(0x0C, 0x66, 0xE4); // #0C66E4
pub const PRIMARY_HOVER: Color32 = Color32::from_rgb(0x00, 0x55, 0xCC); // #0055CC
pub const PRIMARY_DISABLED_BG: Color32 = Color32::from_rgb(0xEB, 0xEC, 0xF0); // #EBECF0
pub const PRIMARY_DISABLED_FG: Color32 = Color32::from_rgb(0x97, 0xA0, 0xAF);

pub const SELECTED_BG: Color32 = Color32::from_rgb(0xE9, 0xF2, 0xFF); // #E9F2FF
pub const SELECTED_TEXT: Color32 = Color32::from_rgb(0x00, 0x55, 0xCC); // #0055CC

pub const SUCCESS_BG: Color32 = Color32::from_rgb(0xDC, 0xFF, 0xF1); // #DCFFF1
pub const SUCCESS_TEXT: Color32 = Color32::from_rgb(0x21, 0x6E, 0x4E); // #216E4E
pub const SUCCESS_BAR: Color32 = Color32::from_rgb(0x22, 0xA0, 0x6B); // #22A06B

pub const WARNING_BG: Color32 = Color32::from_rgb(0xFF, 0xF7, 0xD6); // #FFF7D6
pub const WARNING_TEXT: Color32 = Color32::from_rgb(0x7F, 0x5F, 0x01); // #7F5F01

pub const ERROR_BG: Color32 = Color32::from_rgb(0xFF, 0xEC, 0xEB); // #FFECEB
pub const ERROR_TEXT: Color32 = Color32::from_rgb(0xAE, 0x2E, 0x24); // #AE2E24

pub const NEUTRAL_BG: Color32 = Color32::from_rgb(0xEB, 0xEC, 0xF0); // #EBECF0
pub const NEUTRAL_TEXT: Color32 = Color32::from_rgb(0x44, 0x54, 0x6F); // #44546F

pub const INFO_BG: Color32 = Color32::from_rgb(0xE9, 0xF2, 0xFF); // #E9F2FF
pub const INFO_TEXT: Color32 = Color32::from_rgb(0x00, 0x55, 0xCC); // #0055CC

// ── Typography Scale ─────────────────────────────────────────────────────────
pub const FONT_APP_TITLE: f32 = 22.0;
pub const FONT_SECTION_TITLE: f32 = 15.0;
pub const FONT_BODY: f32 = 13.0;
pub const FONT_SECONDARY: f32 = 12.0;
pub const FONT_BADGE: f32 = 11.0;
pub const FONT_LOG: f32 = 12.0;

// ── Spacing & Geometry Scale ─────────────────────────────────────────────────
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_WINDOW: i8 = 20;

pub const CARD_RADIUS: u8 = 8;
pub const CONTROL_RADIUS: u8 = 6;
pub const CONTROL_HEIGHT: f32 = 34.0;
pub const SMALL_CONTROL_HEIGHT: f32 = 28.0;

pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    if let Some(ui_bytes) = load_first_available_font(&[
        "Inter-Regular.ttf",
        "InterVariable.ttf",
        "Inter.ttf",
        "segoeui.ttf",
    ]) {
        fonts.font_data.insert(
            "ui_primary".to_owned(),
            FontData::from_owned(ui_bytes).into(),
        );
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
            fam.insert(0, "ui_primary".to_owned());
        }
    }

    if let Some(mono_bytes) =
        load_first_available_font(&["JetBrainsMono-Regular.ttf", "consola.ttf"])
    {
        fonts.font_data.insert(
            "ui_mono".to_owned(),
            FontData::from_owned(mono_bytes).into(),
        );
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
            fam.insert(0, "ui_mono".to_owned());
        }
    }

    ctx.set_fonts(fonts);
}

fn load_first_available_font(names: &[&str]) -> Option<Vec<u8>> {
    let mut dirs = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(p) = exe.parent() {
            dirs.push(p.join("fonts"));
        }
    }
    if let Ok(local) = env::var("LOCALAPPDATA") {
        dirs.push(
            PathBuf::from(local)
                .join("Microsoft")
                .join("Windows")
                .join("Fonts"),
        );
    }
    dirs.push(PathBuf::from(r"C:\Windows\Fonts"));

    for name in names {
        for dir in &dirs {
            let candidate = dir.join(name);
            if candidate.is_file() {
                if let Ok(bytes) = fs::read(&candidate) {
                    return Some(bytes);
                }
            }
        }
    }
    None
}

pub fn apply_theme(ctx: &egui::Context) {
    configure_fonts(ctx);

    let mut style = (*ctx.style()).clone();
    style.text_styles = [
        (
            TextStyle::Heading,
            FontId::new(FONT_SECTION_TITLE, FontFamily::Proportional),
        ),
        (
            TextStyle::Body,
            FontId::new(FONT_BODY, FontFamily::Proportional),
        ),
        (
            TextStyle::Button,
            FontId::new(FONT_BODY, FontFamily::Proportional),
        ),
        (
            TextStyle::Small,
            FontId::new(FONT_SECONDARY, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(FONT_LOG, FontFamily::Monospace),
        ),
    ]
    .into();

    style.spacing.item_spacing = Vec2::new(SPACE_SM, SPACE_SM);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.interact_size = Vec2::new(40.0, CONTROL_HEIGHT);
    style.spacing.window_margin = Margin::same(16);
    style.spacing.slider_width = 140.0;

    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = BG_APP;
    visuals.window_fill = BG_SURFACE;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.window_corner_radius = CornerRadius::same(CARD_RADIUS);
    visuals.extreme_bg_color = BG_SURFACE;
    visuals.faint_bg_color = BG_SURFACE_ALT;
    visuals.override_text_color = Some(TEXT_PRIMARY);

    visuals.selection.bg_fill = SELECTED_BG;
    visuals.selection.stroke = Stroke::new(1.0_f32, PRIMARY);

    visuals.widgets.noninteractive.bg_fill = BG_SURFACE_ALT;
    visuals.widgets.noninteractive.weak_bg_fill = BG_SURFACE_ALT;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(CONTROL_RADIUS);

    visuals.widgets.inactive.bg_fill = BG_SURFACE;
    visuals.widgets.inactive.weak_bg_fill = BG_SURFACE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(CONTROL_RADIUS);

    visuals.widgets.hovered.bg_fill = BG_SURFACE_ALT;
    visuals.widgets.hovered.weak_bg_fill = BG_SURFACE_ALT;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER_HOVER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(CONTROL_RADIUS);
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = SELECTED_BG;
    visuals.widgets.active.weak_bg_fill = SELECTED_BG;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5_f32, PRIMARY);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, SELECTED_TEXT);
    visuals.widgets.active.corner_radius = CornerRadius::same(CONTROL_RADIUS);
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = BG_SURFACE;
    visuals.widgets.open.weak_bg_fill = BG_SURFACE;
    visuals.widgets.open.bg_stroke = Stroke::new(1.5_f32, PRIMARY);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.open.corner_radius = CornerRadius::same(CONTROL_RADIUS);

    style.visuals = visuals;
    ctx.set_style(style);
}
