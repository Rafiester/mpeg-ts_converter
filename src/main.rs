#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod media;
mod ui;

use app::App;
use eframe::egui;
use std::sync::Arc;
use ui::theme::{apply_theme, BRAND_ICON_PNG_BYTES};

fn main() -> eframe::Result<()> {
    let icon_data = eframe::icon_data::from_png_bytes(BRAND_ICON_PNG_BYTES).ok();

    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1240.0, 800.0])
        .with_min_inner_size([840.0, 620.0]);
    if let Some(ref icon) = icon_data {
        viewport = viewport.with_icon(Arc::new(icon.clone()));
    }

    let opts = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "TS Rebuild",
        opts,
        Box::new(move |cc| {
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(App::new(&cc.egui_ctx, icon_data.as_ref())))
        }),
    )
}
