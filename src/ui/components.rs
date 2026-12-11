use crate::ui::theme::*;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, TextFormat, TextStyle, Ui, Vec2,
};
use std::path::Path;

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
}

/// Paint a crisp vector semantic status icon (no missing Unicode glyphs).
pub fn paint_tone_icon(painter: &egui::Painter, center: Pos2, radius: f32, tone: SemanticTone) {
    let (bg, fg) = tone.colors();
    painter.circle_filled(center, radius, bg);
    let stroke = Stroke::new(1.6_f32, fg);
    match tone {
        SemanticTone::Passed => {
            let p1 = Pos2::new(center.x - radius * 0.42, center.y + radius * 0.02);
            let p2 = Pos2::new(center.x - radius * 0.10, center.y + radius * 0.36);
            let p3 = Pos2::new(center.x + radius * 0.45, center.y - radius * 0.32);
            painter.line_segment([p1, p2], stroke);
            painter.line_segment([p2, p3], stroke);
        }
        SemanticTone::Warning => {
            painter.line_segment(
                [
                    Pos2::new(center.x, center.y - radius * 0.42),
                    Pos2::new(center.x, center.y + radius * 0.10),
                ],
                stroke,
            );
            painter.circle_filled(Pos2::new(center.x, center.y + radius * 0.40), 1.1, fg);
        }
        SemanticTone::Failed => {
            let d = radius * 0.36;
            painter.line_segment(
                [
                    Pos2::new(center.x - d, center.y - d),
                    Pos2::new(center.x + d, center.y + d),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(center.x + d, center.y - d),
                    Pos2::new(center.x - d, center.y + d),
                ],
                stroke,
            );
        }
        SemanticTone::NotTested => {
            let d = radius * 0.40;
            painter.line_segment(
                [
                    Pos2::new(center.x - d, center.y),
                    Pos2::new(center.x + d, center.y),
                ],
                stroke,
            );
        }
        SemanticTone::Info | SemanticTone::Processing => {
            painter.circle_filled(center, radius * 0.32, fg);
        }
    }
}

/// Cached Frame Shift PNG brand logo (34 logical points, preserving aspect ratio & transparency).
pub fn app_brand_logo(ui: &mut Ui, logo: Option<&egui::TextureHandle>) {
    let target_h = 34.0_f32;
    if let Some(tex) = logo {
        let tex_sz = tex.size_vec2();
        let aspect = if tex_sz.y > 0.0 {
            tex_sz.x / tex_sz.y
        } else {
            1.0
        };
        let draw_sz = Vec2::new(target_h * aspect, target_h);
        ui.add(
            egui::Image::from_texture(tex)
                .fit_to_exact_size(draw_sz)
                .maintain_aspect_ratio(true),
        );
    } else {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(target_h), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(7), BRAND_DEEP_NAVY);
        p.rect_stroke(
            rect,
            CornerRadius::same(7),
            Stroke::new(1.5_f32, BRAND_SOFT_BLUE),
            StrokeKind::Inside,
        );
    }
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .shadow(SHADOW_CARD)
        .inner_margin(Margin::same(SPACE_CARD))
}

pub fn section_card(
    ui: &mut Ui,
    title: &str,
    header_right: impl FnOnce(&mut Ui),
    add_contents: impl FnOnce(&mut Ui),
) {
    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(title)
                    .font(font_medium(FONT_SECTION_TITLE))
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), header_right);
        });
        ui.add_space(SPACE_SM);
        add_contents(ui);
    });
}

pub fn collapsible_card(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    default_open: bool,
    badge: Option<(SemanticTone, &str)>,
    add_contents: impl FnOnce(&mut Ui),
) {
    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        let id = ui.make_persistent_id(id_salt);
        let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            id,
            default_open,
        );

        let header_resp = ui.horizontal(|ui| {
            let (arrow_rect, arrow_resp) =
                ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
            let openness = state.openness(ui.ctx());
            paint_chevron(ui.painter(), arrow_rect.center(), openness, TEXT_SECONDARY);

            let title_resp = ui.add(
                egui::Label::new(
                    RichText::new(title)
                        .font(font_medium(FONT_SECTION_TITLE))
                        .color(TEXT_PRIMARY),
                )
                .sense(Sense::click()),
            );

            if let Some((tone, txt)) = badge {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    status_badge(ui, tone, txt);
                });
            }

            if arrow_resp.clicked() || title_resp.clicked() {
                state.toggle(ui);
            }
        });
        let _ = header_resp;

        state.show_body_unindented(ui, |ui| {
            ui.add_space(SPACE_SM);
            add_contents(ui);
        });
    });
}

fn paint_chevron(painter: &egui::Painter, center: Pos2, openness: f32, color: Color32) {
    // Rotate smoothly from right-pointing (0.0) to down-pointing (1.0)
    let angle = openness * std::f32::consts::FRAC_PI_2;
    let rot = |dx: f32, dy: f32| -> Pos2 {
        let (s, c) = angle.sin_cos();
        Pos2::new(center.x + dx * c - dy * s, center.y + dx * s + dy * c)
    };
    let stroke = Stroke::new(1.6_f32, color);
    let p1 = rot(-2.2, -4.0);
    let p2 = rot(2.2, 0.0);
    let p3 = rot(-2.2, 4.0);
    painter.line_segment([p1, p2], stroke);
    painter.line_segment([p2, p3], stroke);
}

pub fn status_badge(ui: &mut Ui, tone: SemanticTone, text: &str) -> Response {
    let (bg, fg) = tone.colors();
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.set_min_height(BADGE_HEIGHT - 6.0);
            ui.label(RichText::new(text).font(font_regular(FONT_BADGE)).color(fg));
        })
        .response
}

pub fn metadata_chip(ui: &mut Ui, text: &str, accent: bool) {
    let (bg, fg, stroke_col) = if accent {
        (INFO_BG, INFO_TEXT, BORDER_SELECTED)
    } else {
        (BG_SURFACE_ALT, TEXT_SECONDARY, BORDER_SUBTLE)
    };
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, stroke_col))
        .corner_radius(CornerRadius::same(5))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(FONT_HELPER).color(fg));
        });
}

pub fn compact_strip(ui: &mut Ui, tone: SemanticTone, title: &str, detail: Option<&str>) {
    let (bg, fg) = tone.colors();
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(CONTROL_RADIUS))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                paint_tone_icon(ui.painter(), icon_rect.center(), 8.0, tone);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new(title).font(font_medium(FONT_LABEL)).color(fg));
                    if let Some(d) = detail {
                        ui.label(RichText::new(d).size(FONT_HELPER).color(fg));
                    }
                });
            });
        });
}

pub fn primary_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    ui.add_enabled_ui(enabled, |ui| {
        let mut btn = egui::Button::new(RichText::new(label).font(font_regular(FONT_BODY)).color(
            if enabled {
                Color32::WHITE
            } else {
                PRIMARY_DISABLED_FG
            },
        ))
        .corner_radius(CornerRadius::same(CONTROL_RADIUS))
        .min_size(Vec2::new(132.0, CONTROL_HEIGHT));

        if enabled {
            btn = btn.fill(PRIMARY).stroke(Stroke::NONE);
        } else {
            btn = btn
                .fill(PRIMARY_DISABLED_BG)
                .stroke(Stroke::new(1.0_f32, BORDER));
        }

        let prev_hover_bg = ui.visuals().widgets.hovered.weak_bg_fill;
        let prev_hover_stroke = ui.visuals().widgets.hovered.bg_stroke;
        let prev_active_bg = ui.visuals().widgets.active.weak_bg_fill;
        let prev_active_stroke = ui.visuals().widgets.active.bg_stroke;
        if enabled {
            ui.visuals_mut().widgets.hovered.weak_bg_fill = PRIMARY_HOVER;
            ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::NONE;
            ui.visuals_mut().widgets.active.weak_bg_fill = PRIMARY_PRESSED;
            ui.visuals_mut().widgets.active.bg_stroke = Stroke::NONE;
        }
        let resp = ui.add(btn);
        if enabled {
            ui.visuals_mut().widgets.hovered.weak_bg_fill = prev_hover_bg;
            ui.visuals_mut().widgets.hovered.bg_stroke = prev_hover_stroke;
            ui.visuals_mut().widgets.active.weak_bg_fill = prev_active_bg;
            ui.visuals_mut().widgets.active.bg_stroke = prev_active_stroke;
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
        let btn = egui::Button::new(RichText::new(label).size(FONT_HELPER).color(fg))
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(CONTROL_RADIUS))
            .min_size(Vec2::new(0.0, SMALL_CONTROL_HEIGHT));
        ui.add(btn)
    })
    .inner
}

/// Equal-width segmented encoder button with painted status dot.
pub fn segmented_encoder_button(
    ui: &mut Ui,
    width: f32,
    selected: bool,
    enabled: bool,
    available: bool,
    label: &str,
) -> Response {
    let desired = Vec2::new(width.max(108.0), ENCODER_HEIGHT);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(desired, sense);

    let (fill, border_col, text_col) = if !enabled {
        (BG_SURFACE_ALT, BORDER_SUBTLE, PRIMARY_DISABLED_FG)
    } else if selected {
        (SELECTED_BG, BORDER_SELECTED, SELECTED_TEXT)
    } else if resp.is_pointer_button_down_on() {
        (NEUTRAL_BG, BORDER_HOVER, TEXT_PRIMARY)
    } else if resp.hovered() {
        (BG_SURFACE_ALT, BORDER_HOVER, TEXT_PRIMARY)
    } else {
        (BG_SURFACE, BORDER, TEXT_PRIMARY)
    };

    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(CONTROL_RADIUS), fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(CONTROL_RADIUS),
        Stroke::new(if selected { 1.3_f32 } else { 1.0_f32 }, border_col),
        StrokeKind::Inside,
    );

    if resp.has_focus() {
        p.rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(CONTROL_RADIUS + 1),
            Stroke::new(1.5_f32, PRIMARY),
            StrokeKind::Inside,
        );
    }

    let font = if selected {
        font_regular(FONT_LABEL)
    } else {
        font_light(FONT_LABEL)
    };
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font, text_col));
    let dot_r = 3.8_f32;
    let total_w = dot_r * 2.0 + 8.0 + galley.size().x;
    let start_x = rect.center().x - total_w * 0.5;
    let dot_center = Pos2::new(start_x + dot_r, rect.center().y);
    let dot_col = if !available {
        PRIMARY_DISABLED_FG
    } else if selected {
        PRIMARY
    } else {
        SUCCESS_BAR
    };
    p.circle_filled(dot_center, dot_r, dot_col);
    p.galley(
        Pos2::new(
            start_x + dot_r * 2.0 + 8.0,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        text_col,
    );

    resp
}

/// Custom modern horizontal slider (4px track, filled blue progress, 13px crisp thumb,
/// zero mouse-wheel accidental adjustments).
pub fn modern_slider(ui: &mut Ui, value: &mut u32, min: u32, max: u32, width: f32) -> bool {
    let desired = Vec2::new(width.max(90.0), CONTROL_HEIGHT);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click_and_drag());

    let pad = 8.0;
    let track_left = rect.left() + pad;
    let track_right = rect.right() - pad;
    let track_w = (track_right - track_left).max(1.0);
    let cy = rect.center().y;

    let mut changed = false;
    if (resp.clicked() || resp.dragged()) && ui.is_enabled() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - track_left) / track_w).clamp(0.0, 1.0);
            let new_val = (min as f32 + t * (max - min) as f32).round() as u32;
            let clamped = new_val.clamp(min, max);
            if clamped != *value {
                *value = clamped;
                changed = true;
            }
        }
    }

    let t = (*value - min) as f32 / (max - min).max(1) as f32;
    let thumb_x = track_left + t * track_w;

    let p = ui.painter();
    let track_rect = Rect::from_min_max(
        Pos2::new(track_left, cy - 3.0),
        Pos2::new(track_right, cy + 3.0),
    );
    p.rect_filled(track_rect, CornerRadius::same(3), BORDER);

    let fill_col = if ui.is_enabled() {
        PRIMARY
    } else {
        PRIMARY_DISABLED_FG
    };
    let filled_rect = Rect::from_min_max(
        Pos2::new(track_left, cy - 3.0),
        Pos2::new(thumb_x, cy + 3.0),
    );
    p.rect_filled(filled_rect, CornerRadius::same(3), fill_col);

    let active = resp.hovered() || resp.dragged();
    let thumb_r = if active && ui.is_enabled() { 8.0 } else { 7.5 };
    let thumb_center = Pos2::new(thumb_x, cy);
    p.circle_filled(
        Pos2::new(thumb_x, cy + 1.0),
        thumb_r,
        Color32::from_rgba_premultiplied(2, 4, 8, 28),
    );
    p.circle_filled(thumb_center, thumb_r, BG_SURFACE);
    p.circle_stroke(
        thumb_center,
        thumb_r,
        Stroke::new(
            2.0_f32,
            if active && ui.is_enabled() {
                PRIMARY_HOVER
            } else {
                fill_col
            },
        ),
    );

    changed
}

/// Custom square 16×16 checkbox with solid blue fill and crisp white vector checkmark.
pub fn modern_checkbox(
    ui: &mut Ui,
    checked: &mut bool,
    label: &str,
    tooltip: Option<&str>,
) -> Response {
    let font = font_regular(FONT_BODY);
    let text_col = if ui.is_enabled() {
        TEXT_PRIMARY
    } else {
        PRIMARY_DISABLED_FG
    };
    let galley = ui.fonts(|f| f.layout_no_wrap(label.to_owned(), font, text_col));
    let box_sz = 18.0;
    let total_w = box_sz + 8.0 + galley.size().x;
    let total_h = CONTROL_HEIGHT.min(28.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::click());

    if resp.clicked() && ui.is_enabled() {
        *checked = !*checked;
    }

    let box_rect = Rect::from_center_size(
        Pos2::new(rect.left() + box_sz * 0.5, rect.center().y),
        Vec2::splat(box_sz),
    );
    let p = ui.painter();

    if *checked {
        let fill = if !ui.is_enabled() {
            PRIMARY_DISABLED_FG
        } else if resp.is_pointer_button_down_on() {
            PRIMARY_PRESSED
        } else if resp.hovered() {
            PRIMARY_HOVER
        } else {
            PRIMARY
        };
        p.rect_filled(box_rect, CornerRadius::same(4), fill);
        let c = box_rect.center();
        let ck = Stroke::new(2.0_f32, Color32::WHITE);
        p.line_segment(
            [
                Pos2::new(c.x - 4.5, c.y + 0.3),
                Pos2::new(c.x - 1.3, c.y + 3.6),
            ],
            ck,
        );
        p.line_segment(
            [
                Pos2::new(c.x - 1.3, c.y + 3.6),
                Pos2::new(c.x + 4.8, c.y - 3.4),
            ],
            ck,
        );
    } else {
        let stroke_col = if !ui.is_enabled() {
            BORDER_SUBTLE
        } else if resp.hovered() {
            PRIMARY
        } else {
            BORDER_HOVER
        };
        p.rect_filled(box_rect, CornerRadius::same(4), BG_SURFACE);
        p.rect_stroke(
            box_rect,
            CornerRadius::same(4),
            Stroke::new(1.5_f32, stroke_col),
            StrokeKind::Inside,
        );
    }

    if resp.has_focus() {
        p.rect_stroke(
            box_rect.expand(2.0),
            CornerRadius::same(5),
            Stroke::new(1.5_f32, PRIMARY),
            StrokeKind::Inside,
        );
    }

    p.galley(
        Pos2::new(
            box_rect.right() + 8.0,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        text_col,
    );

    if let Some(tip) = tooltip {
        resp.clone().on_hover_text(tip);
    }
    resp
}

pub fn form_label(ui: &mut Ui, text: &str, tooltip: Option<&str>) {
    let resp = ui.label(
        RichText::new(text)
            .font(font_light(FONT_LABEL))
            .color(TEXT_SECONDARY),
    );
    if let Some(tip) = tooltip {
        resp.on_hover_text(tip);
    }
}

/// Compact selected-file / output-file box showing filename prominently with full-path tooltip.
pub fn file_name_field(ui: &mut Ui, path: Option<&Path>, placeholder: &str, width: f32) {
    let (display, full_tip) = match path {
        Some(p) => {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string());
            (name, Some(p.display().to_string()))
        }
        None => (placeholder.to_owned(), None),
    };
    let col = if path.is_some() {
        TEXT_PRIMARY
    } else {
        TEXT_MUTED
    };

    let resp = egui::Frame::new()
        .fill(BG_SURFACE_ALT)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(CONTROL_RADIUS))
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_min_width(width.max(80.0));
            ui.set_max_width(width.max(80.0));
            ui.set_min_height(CONTROL_HEIGHT - 14.0);
            let rich = if path.is_some() {
                RichText::new(display)
                    .font(font_regular(FONT_LABEL))
                    .color(col)
            } else {
                RichText::new(display).size(FONT_LABEL).color(col)
            };
            ui.add(egui::Label::new(rich).truncate().selectable(true))
        })
        .response;

    if let Some(full) = full_tip {
        resp.on_hover_text(full);
    }
}

/// Thin 8px modern progress bar (blue converting, green complete, red failed).
pub fn thin_progress_bar(ui: &mut Ui, fraction: f32, fill_color: Color32) {
    let frac = fraction.clamp(0.0, 1.0);
    let desired = Vec2::new(ui.available_width(), 8.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(4), NEUTRAL_BG);
    if frac > 0.0 {
        let filled = Rect::from_min_size(rect.min, Vec2::new(rect.width() * frac, rect.height()));
        p.rect_filled(filled, CornerRadius::same(4), fill_color);
    }
}

/// Compact 35px structured validation row with painted icon, label, status badge,
/// hover tooltip, and click-to-expand detail.
pub fn compact_validation_row(
    ui: &mut Ui,
    id_salt: &str,
    title: &str,
    tone: SemanticTone,
    badge_label: &str,
    full_detail: &str,
) {
    let id = ui.make_persistent_id(id_salt);
    let mut expanded = ui.data_mut(|d| d.get_temp::<bool>(id).unwrap_or(false));

    let resp = egui::Frame::new()
        .fill(BG_SURFACE_ALT)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(CONTROL_RADIUS))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(VALIDATION_ROW_HEIGHT - 12.0);
            let row_click = ui
                .horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                    paint_tone_icon(ui.painter(), icon_rect.center(), 8.0, tone);

                    let lbl = ui.add(
                        egui::Label::new(
                            RichText::new(title)
                                .font(font_light(FONT_LABEL))
                                .color(TEXT_PRIMARY),
                        )
                        .sense(Sense::click()),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        status_badge(ui, tone, badge_label);
                    });
                    lbl.clicked()
                })
                .inner;

            if row_click {
                expanded = !expanded;
                ui.data_mut(|d| d.insert_temp(id, expanded));
            }

            if expanded {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(full_detail)
                            .size(FONT_HELPER)
                            .color(TEXT_SECONDARY),
                    )
                    .wrap(),
                );
            }
        })
        .response;

    if !full_detail.is_empty() {
        resp.on_hover_text(full_detail);
    }
}

/// Subtle semantic log line coloring while preserving exact raw text for selection/copy.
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

pub fn paint_drop_overlay(ctx: &egui::Context) {
    let rect = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("drop_overlay"),
    ));
    painter.rect_filled(
        rect,
        0.0,
        Color32::from_rgba_unmultiplied(0x0C, 0x66, 0xE4, 18),
    );
    painter.rect_stroke(
        rect.shrink(8.0),
        CornerRadius::same(CARD_RADIUS),
        Stroke::new(2.0_f32, PRIMARY),
        StrokeKind::Inside,
    );
}
