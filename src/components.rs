use crate::theme::*;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, TextFormat, TextStyle, Ui, Vec2,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SemanticTone {
    Passed,
    Warning,
    Failed,
    NotTested,
    Info,
    Processing,
}

impl SemanticTone {
    pub fn colors(self) -> (Color32, Color32) {
        match self {
            SemanticTone::Passed => (SUCCESS_BG, SUCCESS_TEXT),
            SemanticTone::Warning => (WARNING_BG, WARNING_TEXT),
            SemanticTone::Failed => (ERROR_BG, ERROR_TEXT),
            SemanticTone::NotTested => (NEUTRAL_BG, NEUTRAL_TEXT),
            SemanticTone::Info | SemanticTone::Processing => (INFO_BG, INFO_TEXT),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            SemanticTone::Passed => "✓",
            SemanticTone::Warning => "!",
            SemanticTone::Failed => "✕",
            SemanticTone::NotTested => "—",
            SemanticTone::Info => "i",
            SemanticTone::Processing => "•",
        }
    }
}

/// Minimal native vector app badge (32×32 solid brand blue square with play glyph).
pub fn app_icon_badge(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), PRIMARY);
    let cx = rect.center().x + 1.0;
    let cy = rect.center().y;
    let tri = vec![
        Pos2::new(cx - 5.5, cy - 6.5),
        Pos2::new(cx - 5.5, cy + 6.5),
        Pos2::new(cx + 6.5, cy),
    ];
    p.add(egui::Shape::convex_polygon(
        tri,
        Color32::WHITE,
        Stroke::NONE,
    ));
}

pub fn section_card(
    ui: &mut Ui,
    title: &str,
    subtitle: Option<&str>,
    header_right: impl FnOnce(&mut Ui),
    add_contents: impl FnOnce(&mut Ui),
) {
    egui::Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(Margin::same(SPACE_LG as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new(title)
                            .size(FONT_SECTION_TITLE)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    if let Some(sub) = subtitle {
                        ui.label(RichText::new(sub).size(FONT_SECONDARY).color(TEXT_MUTED));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), header_right);
            });
            ui.add_space(SPACE_MD);
            add_contents(ui);
        });
}

pub fn status_badge(ui: &mut Ui, tone: SemanticTone, text: &str) -> Response {
    let (bg, fg) = tone.colors();
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(7, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(
                    RichText::new(format!("{} {}", tone.icon(), text))
                        .size(FONT_BADGE)
                        .strong()
                        .color(fg),
                );
            });
        })
        .response
}

pub fn metadata_chip(ui: &mut Ui, text: &str, accent: bool) {
    let (bg, fg) = if accent {
        (INFO_BG, INFO_TEXT)
    } else {
        (BG_SURFACE_ALT, TEXT_SECONDARY)
    };
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(
            1.0_f32,
            if accent { BORDER_SELECTED } else { BORDER },
        ))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(FONT_SECONDARY).color(fg));
        });
}

pub fn semantic_banner(ui: &mut Ui, tone: SemanticTone, title: &str, detail: Option<&str>) {
    let (bg, fg) = tone.colors();
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(CONTROL_RADIUS))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    RichText::new(tone.icon())
                        .size(FONT_BODY)
                        .strong()
                        .color(fg),
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(title).size(FONT_BODY).strong().color(fg));
                    if let Some(d) = detail {
                        ui.label(RichText::new(d).size(FONT_SECONDARY).color(fg));
                    }
                });
            });
        });
}

pub fn primary_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    ui.add_enabled_ui(enabled, |ui| {
        let mut btn = egui::Button::new(RichText::new(label).size(FONT_BODY).strong().color(
            if enabled {
                Color32::WHITE
            } else {
                PRIMARY_DISABLED_FG
            },
        ))
        .corner_radius(CornerRadius::same(CONTROL_RADIUS))
        .min_size(Vec2::new(118.0, CONTROL_HEIGHT));

        if enabled {
            btn = btn.fill(PRIMARY).stroke(Stroke::NONE);
        } else {
            btn = btn
                .fill(PRIMARY_DISABLED_BG)
                .stroke(Stroke::new(1.0_f32, BORDER));
        }

        // Apply hover brand blue when enabled
        let prev_hover_bg = ui.visuals().widgets.hovered.weak_bg_fill;
        let prev_hover_stroke = ui.visuals().widgets.hovered.bg_stroke;
        if enabled {
            ui.visuals_mut().widgets.hovered.weak_bg_fill = PRIMARY_HOVER;
            ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::NONE;
        }
        let resp = ui.add(btn);
        if enabled {
            ui.visuals_mut().widgets.hovered.weak_bg_fill = prev_hover_bg;
            ui.visuals_mut().widgets.hovered.bg_stroke = prev_hover_stroke;
        }
        resp
    })
    .inner
}

pub fn secondary_button(ui: &mut Ui, label: &str, enabled: bool, min_width: f32) -> Response {
    ui.add_enabled_ui(enabled, |ui| {
        let fg = if enabled {
            TEXT_PRIMARY
        } else {
            PRIMARY_DISABLED_FG
        };
        let fill = if enabled { BG_SURFACE } else { BG_SURFACE_ALT };
        let btn = egui::Button::new(RichText::new(label).size(FONT_BODY).color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(CONTROL_RADIUS))
            .min_size(Vec2::new(min_width, CONTROL_HEIGHT));
        ui.add(btn)
    })
    .inner
}

pub fn compact_toolbar_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    ui.add_enabled_ui(enabled, |ui| {
        let fg = if enabled {
            TEXT_SECONDARY
        } else {
            PRIMARY_DISABLED_FG
        };
        let btn = egui::Button::new(RichText::new(label).size(FONT_SECONDARY).color(fg))
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(CONTROL_RADIUS))
            .min_size(Vec2::new(0.0, SMALL_CONTROL_HEIGHT));
        ui.add(btn)
    })
    .inner
}

pub fn segmented_option(
    ui: &mut Ui,
    selected: bool,
    enabled: bool,
    label: &str,
    sub_badge: Option<&str>,
) -> Response {
    let (fill, border_col, text_col) = if !enabled {
        (BG_SURFACE_ALT, BORDER, PRIMARY_DISABLED_FG)
    } else if selected {
        (SELECTED_BG, BORDER_SELECTED, SELECTED_TEXT)
    } else {
        (BG_SURFACE, BORDER, TEXT_PRIMARY)
    };

    let full_label = match sub_badge {
        Some(s) => format!("{label}  ·  {s}"),
        None => label.to_owned(),
    };

    ui.add_enabled_ui(enabled, |ui| {
        let mut rich = RichText::new(full_label).size(FONT_BODY).color(text_col);
        if selected {
            rich = rich.strong();
        }
        let btn = egui::Button::new(rich)
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, border_col))
            .corner_radius(CornerRadius::same(CONTROL_RADIUS))
            .min_size(Vec2::new(0.0, CONTROL_HEIGHT));
        ui.add(btn)
    })
    .inner
}

pub fn form_label(ui: &mut Ui, text: &str, tooltip: Option<&str>) {
    let resp = ui.label(RichText::new(text).size(FONT_BODY).color(TEXT_SECONDARY));
    if let Some(tip) = tooltip {
        resp.on_hover_text(tip);
    }
}

/// Full-width styled read-only path box with ellipsis truncation and complete path tooltip.
pub fn path_field(ui: &mut Ui, value: Option<&str>, placeholder: &str, width: f32) {
    let display = value.unwrap_or(placeholder);
    let col = if value.is_some() {
        TEXT_PRIMARY
    } else {
        TEXT_MUTED
    };

    let frame_resp = egui::Frame::new()
        .fill(BG_SURFACE_ALT)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(CONTROL_RADIUS))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_min_width(width.max(80.0));
            ui.set_max_width(width.max(80.0));
            ui.set_min_height(CONTROL_HEIGHT - 14.0);
            ui.add(
                egui::Label::new(RichText::new(display).size(FONT_BODY).color(col))
                    .truncate()
                    .selectable(true),
            )
        });

    if let Some(full) = value {
        frame_resp.response.on_hover_text(full);
    }
}

/// Thin 8px modern progress bar (blue while converting, green on completion, red on error).
pub fn thin_progress_bar(ui: &mut Ui, fraction: f32, fill_color: Color32) {
    let frac = fraction.clamp(0.0, 1.0);
    let desired = Vec2::new(ui.available_width(), 8.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(4), NEUTRAL_BG);
    if frac > 0.0 {
        let filled = Rect::from_min_size(rect.min, Vec2::new(rect.width() * frac, rect.height()));
        painter.rect_filled(filled, CornerRadius::same(4), fill_color);
    }
}

pub fn validation_row(
    ui: &mut Ui,
    title: &str,
    tone: SemanticTone,
    badge_label: &str,
    summary: &str,
    full_detail: &str,
) {
    let row_resp = egui::Frame::new()
        .fill(BG_SURFACE_ALT)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(CONTROL_RADIUS))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(FONT_BODY)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    status_badge(ui, tone, badge_label);
                });
            });
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(summary)
                        .size(FONT_SECONDARY)
                        .color(TEXT_SECONDARY),
                )
                .wrap(),
            );
        })
        .response;

    if full_detail != summary && !full_detail.is_empty() {
        row_resp.on_hover_text(full_detail);
    }
}

/// Subtle semantic log line coloring while preserving the exact raw text for selection/copy.
pub fn semantic_log_layout(ui: &Ui, text: &str, wrap_width: f32) -> std::sync::Arc<egui::Galley> {
    let font_id: FontId = TextStyle::Monospace.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = wrap_width;

    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            job.append(
                "\n",
                0.0,
                TextFormat::simple(font_id.clone(), TEXT_SECONDARY),
            );
        }
        let color = classify_log_line_color(line);
        job.append(line, 0.0, TextFormat::simple(font_id.clone(), color));
    }
    ui.fonts(|f| f.layout_job(job))
}

fn classify_log_line_color(line: &str) -> Color32 {
    let lower = line.to_ascii_lowercase();
    if lower.contains("error") || lower.contains("failed") || lower.contains("invalid") {
        ERROR_TEXT
    } else if lower.contains("warning")
        || lower.contains("wrong sample count")
        || lower.contains("malformed")
        || lower.contains("discrepancy")
        || lower.contains("incomplete")
        || lower.contains("uncertain")
    {
        WARNING_TEXT
    } else if lower.contains("passed") || lower.contains("completed") || lower.contains("recovered")
    {
        SUCCESS_TEXT
    } else if lower.contains("diagnostics:")
        || lower.contains("probing")
        || lower.contains("debug")
        || lower.contains("running optional")
    {
        INFO_TEXT
    } else {
        TEXT_SECONDARY
    }
}

/// Render subtle drop highlight around the viewport while dragging files over the window.
pub fn paint_drop_overlay(ctx: &egui::Context) {
    let rect = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("drop_overlay"),
    ));
    painter.rect_filled(
        rect,
        0.0,
        Color32::from_rgba_unmultiplied(0x0C, 0x66, 0xE4, 20),
    );
    painter.rect_stroke(
        rect.shrink(10.0),
        CornerRadius::same(CARD_RADIUS),
        Stroke::new(2.0_f32, PRIMARY),
        StrokeKind::Inside,
    );
}
