use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle, Vec2,
};
use std::{env, fs, path::PathBuf, sync::Arc};

// ── Color Tokens (Atlassian / Linear Compact SaaS Palette) ───────────────────
pub const BG_APP: Color32 = Color32::from_rgb(0xF1, 0xF3, 0xF6); // #F1F3F6
pub const BG_SURFACE: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF); // #FFFFFF
pub const BG_SURFACE_ALT: Color32 = Color32::from_rgb(0xF7, 0xF8, 0xFA); // #F7F8FA

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0x17, 0x2B, 0x4D); // #172B4D
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0x44, 0x54, 0x6F); // #44546F
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x75, 0x81, 0x95); // #758195

pub const BORDER: Color32 = Color32::from_rgb(0xD5, 0xDA, 0xE2); // #D5DAE2
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(0xE4, 0xE7, 0xEC); // #E4E7EC
pub const BORDER_HOVER: Color32 = Color32::from_rgb(0xA5, 0xAD, 0xBA); // #A5ADBA
pub const BORDER_SELECTED: Color32 = Color32::from_rgb(0x85, 0xB8, 0xFF); // #85B8FF

pub const PRIMARY: Color32 = Color32::from_rgb(0x0C, 0x66, 0xE4); // #0C66E4
pub const PRIMARY_HOVER: Color32 = Color32::from_rgb(0x00, 0x55, 0xCC); // #0055CC
pub const PRIMARY_PRESSED: Color32 = Color32::from_rgb(0x09, 0x3B, 0x9B); // #093B9B
pub const PRIMARY_DISABLED_BG: Color32 = Color32::from_rgb(0xEB, 0xEC, 0xF0); // #EBECF0
pub const PRIMARY_DISABLED_FG: Color32 = Color32::from_rgb(0x89, 0x93, 0xA4);

pub const SELECTED_BG: Color32 = Color32::from_rgb(0xE9, 0xF2, 0xFF); // #E9F2FF
pub const SELECTED_TEXT: Color32 = Color32::from_rgb(0x00, 0x55, 0xCC); // #0055CC

pub const SUCCESS_BG: Color32 = Color32::from_rgb(0xDC, 0xFF, 0xF1); // #DCFFF1
pub const SUCCESS_TEXT: Color32 = Color32::from_rgb(0x21, 0x6E, 0x4E); // #216E4E
pub const SUCCESS_BAR: Color32 = Color32::from_rgb(0x22, 0xA0, 0x6B); // #22A06B

pub const WARNING_BG: Color32 = Color32::from_rgb(0xFF, 0xF0, 0xB3); // #FFF0B3
pub const WARNING_TEXT: Color32 = Color32::from_rgb(0x7F, 0x5F, 0x01); // #7F5F01

pub const ERROR_BG: Color32 = Color32::from_rgb(0xFF, 0xEC, 0xEB); // #FFECEB
pub const ERROR_TEXT: Color32 = Color32::from_rgb(0xAE, 0x2E, 0x24); // #AE2E24

pub const NEUTRAL_BG: Color32 = Color32::from_rgb(0xEB, 0xEC, 0xF0); // #EBECF0
pub const NEUTRAL_TEXT: Color32 = Color32::from_rgb(0x44, 0x54, 0x6F); // #44546F

pub const INFO_BG: Color32 = Color32::from_rgb(0xE9, 0xF2, 0xFF); // #E9F2FF
pub const INFO_TEXT: Color32 = Color32::from_rgb(0x00, 0x55, 0xCC); // #0055CC

// ── Elevation System (Centralized Shadows) ───────────────────────────────────
pub const SHADOW_CARD: Shadow = Shadow {
    offset: [0, 2],
    blur: 8,
    spread: 0,
    color: Color32::from_rgba_premultiplied(2, 4, 8, 26), // ~10% #172B4D
};

pub const SHADOW_ELEVATED: Shadow = Shadow {
    offset: [0, 4],
    blur: 16,
    spread: 0,
    color: Color32::from_rgba_premultiplied(4, 7, 13, 42), // ~16% #172B4D
};

pub const SHADOW_FOOTER: Shadow = Shadow {
    offset: [0, -2],
    blur: 10,
    spread: 0,
    color: Color32::from_rgba_premultiplied(2, 4, 8, 22), // ~9% #172B4D
};

// ── Typography Scale ─────────────────────────────────────────────────────────
pub const FONT_APP_TITLE: f32 = 21.0;
pub const FONT_SECTION_TITLE: f32 = 14.5;
pub const FONT_BODY: f32 = 13.0;
pub const FONT_LABEL: f32 = 12.5;
pub const FONT_HELPER: f32 = 11.5;
pub const FONT_METRIC: f32 = 13.0;
pub const FONT_BADGE: f32 = 11.0;
pub const FONT_LOG: f32 = 11.5;

pub fn semibold_family() -> FontFamily {
    FontFamily::Name(Arc::from("semibold"))
}

pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, semibold_family())
}

pub fn font_regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

// ── Compact Spacing & Geometry Scale ─────────────────────────────────────────
#[allow(dead_code)]
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_SECTION: f32 = 10.0;
pub const SPACE_COL_GAP: f32 = 12.0;
pub const SPACE_CARD: i8 = 12;
pub const SPACE_WINDOW: i8 = 12;

pub const CARD_RADIUS: u8 = 8;
pub const CONTROL_RADIUS: u8 = 5;
pub const CONTROL_HEIGHT: f32 = 31.0;
pub const SMALL_CONTROL_HEIGHT: f32 = 26.0;
pub const FORM_ROW_GAP: f32 = 8.0;

pub fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let default_prop = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    if let Some(ui_bytes) = load_first_available_font(&[
        "Inter-Regular.ttf",
        "InterVariable.ttf",
        "Inter.ttf",
        "segoeui.ttf",
    ]) {
        fonts.font_data.insert(
            "ui_regular".to_owned(),
            FontData::from_owned(ui_bytes).into(),
        );
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
            fam.insert(0, "ui_regular".to_owned());
        }
    }

    let mut semi_list = default_prop;
    if let Some(semi_bytes) = load_first_available_font(&[
        "Inter-SemiBold.ttf",
        "Inter-Medium.ttf",
        "seguisb.ttf",
        "segoeuib.ttf",
    ]) {
        fonts.font_data.insert(
            "ui_semibold".to_owned(),
            FontData::from_owned(semi_bytes).into(),
        );
        semi_list.insert(0, "ui_semibold".to_owned());
    } else if fonts.font_data.contains_key("ui_regular") {
        semi_list.insert(0, "ui_regular".to_owned());
    }
    fonts.families.insert(semibold_family(), semi_list);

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
        (TextStyle::Heading, font_semibold(FONT_SECTION_TITLE)),
        (TextStyle::Body, font_regular(FONT_BODY)),
        (TextStyle::Button, font_regular(FONT_BODY)),
        (TextStyle::Small, font_regular(FONT_HELPER)),
        (
            TextStyle::Monospace,
            FontId::new(FONT_LOG, FontFamily::Monospace),
        ),
    ]
    .into();

    style.spacing.item_spacing = Vec2::new(SPACE_SM, SPACE_SM);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.interact_size = Vec2::new(36.0, CONTROL_HEIGHT);
    style.spacing.window_margin = Margin::same(12);
    style.spacing.combo_height = 220.0;
    style.spacing.scroll = egui::style::ScrollStyle {
        bar_width: 7.0,
        floating: false,
        ..Default::default()
    };

    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = BG_APP;
    visuals.window_fill = BG_SURFACE;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.window_corner_radius = CornerRadius::same(CARD_RADIUS);
    visuals.window_shadow = SHADOW_ELEVATED;
    visuals.popup_shadow = SHADOW_ELEVATED;
    visuals.extreme_bg_color = BG_SURFACE;
    visuals.faint_bg_color = BG_SURFACE_ALT;
    visuals.override_text_color = Some(TEXT_PRIMARY);

    visuals.selection.bg_fill = SELECTED_BG;
    visuals.selection.stroke = Stroke::new(1.5_f32, PRIMARY);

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
