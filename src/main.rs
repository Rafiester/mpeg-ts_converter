#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod diagnostics;
mod pipeline;

use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke, Vec2};
use pipeline::{
    detect_encoders, detect_tools, format_bytes, format_clock, probe_source, rebuild,
    CompletionInfo, Encoder, EncoderSupport, Job, ProgressUpdate, SourceInfo, ToolPaths,
    WorkerEvent,
};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
        Arc,
    },
    thread,
    time::Duration,
};

const ACCENT_RED: Color32 = Color32::from_rgb(220, 38, 38); // #DC2626
const BG_PAGE: Color32 = Color32::from_rgb(244, 245, 247); // #F4F5F7
const BG_CARD: Color32 = Color32::WHITE;
const BORDER_SUBTLE: Color32 = Color32::from_rgb(223, 225, 230); // #DFE1E6
const TEXT_PRIMARY: Color32 = Color32::from_rgb(23, 43, 77); // #172B4D
const TEXT_MUTED: Color32 = Color32::from_rgb(94, 108, 132); // #5E6C84
const BG_WARN: Color32 = Color32::from_rgb(255, 250, 230);
const TEXT_WARN: Color32 = Color32::from_rgb(151, 79, 12);
const BG_ERR: Color32 = Color32::from_rgb(255, 235, 230);
const TEXT_ERR: Color32 = Color32::from_rgb(222, 53, 11);
const BG_OK: Color32 = Color32::from_rgb(227, 252, 239);
const TEXT_OK: Color32 = Color32::from_rgb(0, 102, 68);

const SPEED_OPTIONS: [(f64, &str); 7] = [
    (1.00, "1.00×"),
    (1.25, "1.25×"),
    (1.50, "1.50×"),
    (1.75, "1.75×"),
    (2.00, "2.00×"),
    (3.00, "3.00×"),
    (4.00, "4.00×"),
];

const FPS_OPTIONS: [(&str, &str); 9] = [
    ("Auto", "Original CFR"),
    ("24000/1001", "23.976 fps"),
    ("24", "24 fps"),
    ("25", "25 fps"),
    ("30000/1001", "29.97 fps"),
    ("30", "30 fps"),
    ("50", "50 fps"),
    ("60000/1001", "59.94 fps"),
    ("60", "60 fps"),
];

fn main() -> eframe::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([720.0, 740.0])
            .with_min_inner_size([620.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "TS Rebuild",
        opts,
        Box::new(|cc| {
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(App::new()))
        }),
    )
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = BG_PAGE;
    visuals.window_fill = BG_CARD;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.selection.bg_fill = ACCENT_RED;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT_RED);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(250, 251, 252);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(179, 186, 197));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);
    visuals.widgets.active.corner_radius = CornerRadius::same(4);
    ctx.set_visuals(visuals);
}

enum ProbeEvent {
    Result(PathBuf, Result<SourceInfo, String>),
}

struct App {
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    source_info: Option<SourceInfo>,
    probe_error: Option<String>,
    probe_rx: Option<Receiver<ProbeEvent>>,
    probing: bool,

    encoder: Encoder,
    encoder_support: EncoderSupport,
    fps: String,
    quality: u32,
    speed: f64,
    audio_sync: bool,
    preserve_pitch: bool,
    detailed_diagnostics: bool,

    manual_ffmpeg: Option<PathBuf>,
    manual_ffprobe: Option<PathBuf>,
    tools: ToolPaths,

    status: String,
    progress: Option<ProgressUpdate>,
    completion: Option<CompletionInfo>,
    error_message: Option<String>,
    logs: VecDeque<String>,

    worker_rx: Option<Receiver<WorkerEvent>>,
    cancel: Arc<AtomicBool>,
    close_pending: bool,
}

impl App {
    fn new() -> Self {
        let tools = detect_tools(None, None);
        let encoder_support =
            tools
                .ffmpeg
                .as_deref()
                .map(detect_encoders)
                .unwrap_or(EncoderSupport {
                    nvenc: false,
                    libx264: false,
                });
        let encoder = if encoder_support.nvenc {
            Encoder::Nvidia
        } else {
            Encoder::Cpu
        };

        Self {
            input: None,
            output: None,
            source_info: None,
            probe_error: None,
            probe_rx: None,
            probing: false,
            encoder,
            encoder_support,
            fps: "Auto".into(),
            quality: 19,
            speed: 1.0,
            audio_sync: true,
            preserve_pitch: true,
            detailed_diagnostics: false,
            manual_ffmpeg: None,
            manual_ffprobe: None,
            tools,
            status: "Ready".into(),
            progress: None,
            completion: None,
            error_message: None,
            logs: VecDeque::new(),
            worker_rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            close_pending: false,
        }
    }

    fn refresh_tools(&mut self) {
        self.tools = detect_tools(
            self.manual_ffmpeg.as_deref(),
            self.manual_ffprobe.as_deref(),
        );
        self.encoder_support =
            self.tools
                .ffmpeg
                .as_deref()
                .map(detect_encoders)
                .unwrap_or(EncoderSupport {
                    nvenc: false,
                    libx264: false,
                });
        if self.encoder == Encoder::Nvidia
            && !self.encoder_support.nvenc
            && self.encoder_support.libx264
        {
            self.encoder = Encoder::Cpu;
        } else if self.encoder == Encoder::Cpu && self.encoder_support.nvenc {
            self.encoder = Encoder::Nvidia;
        }
    }

    fn tools_ready(&self) -> bool {
        self.tools.ffmpeg.is_some() && self.tools.ffprobe.is_some()
    }

    fn select_input(&mut self, path: PathBuf) {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        self.output = Some(path.with_file_name(format!("{stem}_rebuild.mp4")));
        self.input = Some(path.clone());
        self.source_info = None;
        self.probe_error = None;
        self.completion = None;
        self.error_message = None;
        self.progress = None;
        self.status = "Ready".into();

        if let Some(ffprobe) = self.tools.ffprobe.clone() {
            self.probing = true;
            let (tx, rx) = mpsc::channel();
            self.probe_rx = Some(rx);
            thread::spawn(move || {
                let res = probe_source(&ffprobe, &path);
                let _ = tx.send(ProbeEvent::Result(path, res));
            });
        } else {
            self.probe_error = Some("FFprobe not found; cannot inspect source metadata.".into());
        }
    }

    fn start_rebuild(&mut self) {
        let (Some(input), Some(output), Some(ffmpeg), Some(ffprobe)) = (
            self.input.clone(),
            self.output.clone(),
            self.tools.ffmpeg.clone(),
            self.tools.ffprobe.clone(),
        ) else {
            return;
        };

        let job = Job {
            input,
            output,
            encoder: self.encoder,
            fps: self.fps.clone(),
            quality: self.quality,
            speed: self.speed,
            audio_sync: self.audio_sync,
            preserve_pitch: self.preserve_pitch,
            detailed_diagnostics: self.detailed_diagnostics,
            ffmpeg_path: ffmpeg,
            ffprobe_path: ffprobe,
        };

        self.logs.clear();
        self.completion = None;
        self.error_message = None;
        self.progress = Some(ProgressUpdate {
            fraction: 0.0,
            processed_secs: 0.0,
            expected_secs: self
                .source_info
                .as_ref()
                .and_then(|s| s.duration_secs.map(|d| d / self.speed)),
            speed_text: "—".into(),
            elapsed_secs: 0.0,
            eta_secs: None,
            output_bytes: 0,
            status_text: "Starting…".into(),
        });
        self.status = "Working…".into();
        self.cancel = Arc::new(AtomicBool::new(false));

        let (tx, rx) = mpsc::channel();
        self.worker_rx = Some(rx);
        let cancel = self.cancel.clone();
        thread::spawn(move || {
            let result = rebuild(&job, &tx, &cancel);
            let _ = tx.send(WorkerEvent::Done(result));
        });
    }

    fn poll_events(&mut self) {
        if let Some(rx) = &self.probe_rx {
            let items: Vec<_> = rx.try_iter().collect();
            for ProbeEvent::Result(path, res) in items {
                if self.input.as_ref() == Some(&path) {
                    self.probing = false;
                    self.probe_rx = None;
                    match res {
                        Ok(info) => {
                            self.source_info = Some(info);
                            self.probe_error = None;
                        }
                        Err(e) => {
                            self.source_info = None;
                            self.probe_error = Some(e);
                        }
                    }
                }
            }
        }

        if let Some(rx) = &self.worker_rx {
            let events: Vec<_> = rx.try_iter().collect();
            for ev in events {
                match ev {
                    WorkerEvent::Info(line) => {
                        if self.logs.len() >= 150 {
                            self.logs.pop_front();
                        }
                        self.logs.push_back(line);
                    }
                    WorkerEvent::Progress(p) => {
                        self.status = p.status_text.clone();
                        self.progress = Some(p);
                    }
                    WorkerEvent::Done(res) => {
                        self.worker_rx = None;
                        match res {
                            Ok(info) => {
                                self.status = "Completed".into();
                                if let Some(p) = &mut self.progress {
                                    p.fraction = 1.0;
                                    p.status_text = "Completed".into();
                                }
                                self.completion = Some(info);
                                self.error_message = None;
                            }
                            Err(err) => {
                                self.status = if self.cancel.load(Ordering::Relaxed) {
                                    "Cancelled".into()
                                } else {
                                    "Failed".into()
                                };
                                self.error_message = Some(err);
                            }
                        }
                    }
                }
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll_events();

        let busy = self.worker_rx.is_some();
        if busy && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_pending = true;
            self.cancel.store(true, Ordering::Relaxed);
            self.status = "Cancelling before exit…".into();
        }
        if !busy && self.close_pending {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if busy || self.probing {
            ctx.request_repaint_after(Duration::from_millis(120));
        }

        // Drag-and-drop file import
        if !busy {
            let dropped: Vec<PathBuf> = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .iter()
                    .filter_map(|f| f.path.clone())
                    .collect()
            });
            if let Some(path) = dropped.into_iter().find(|p| is_supported_input(p)) {
                self.select_input(path);
            }
        }

        let hovering_file = !busy && ctx.input(|i| !i.raw.hovered_files.is_empty());

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG_PAGE).inner_margin(Margin::same(16)))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);

                // Header
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("TS Rebuild")
                                .size(22.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(
                                "Re-encode MPEG-TS & MP4 recordings into editing-ready CFR MP4",
                            )
                            .size(12.5)
                            .color(TEXT_MUTED),
                        );
                    });
                });

                // Dependency banner / manual selector
                if !self.tools_ready() {
                    banner(
                        ui,
                        BG_ERR,
                        TEXT_ERR,
                        "FFmpeg and FFprobe are required. Place them next to ts-rebuild.exe, in a bin/ folder, on PATH, or select them below.",
                    );
                }

                // Source & Output Card
                card_frame(ui, |ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Source & Output").strong().size(13.5));
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    RichText::new("Supports .ts, .mts, .m2ts, .mp4 (drag & drop)")
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                            });
                        });

                        ui.horizontal(|ui| {
                            if ui.button("Browse file…").clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .add_filter("Video", &["ts", "mts", "m2ts", "mp4"])
                                    .pick_file()
                                {
                                    self.select_input(p);
                                }
                            }
                            let input_text = self
                                .input
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| "Drop a recording here or click Browse file…".into());
                            ui.add(
                                egui::Label::new(RichText::new(input_text).color(
                                    if self.input.is_some() {
                                        TEXT_PRIMARY
                                    } else {
                                        TEXT_MUTED
                                    },
                                ))
                                .truncate(),
                            );
                        });

                        if self.probing {
                            ui.label(RichText::new("Inspecting source metadata…").size(12.0).color(TEXT_MUTED));
                        } else if let Some(info) = &self.source_info {
                            ui.label(
                                RichText::new(info.summary(self.speed))
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                            );
                        } else if let Some(err) = &self.probe_error {
                            ui.label(RichText::new(err).size(12.0).color(TEXT_ERR));
                        }

                        ui.horizontal(|ui| {
                            if ui.button("Save as…").clicked() {
                                let mut dialog = rfd::FileDialog::new().add_filter("MP4", &["mp4"]);
                                if let Some(p) = &self.output {
                                    if let Some(parent) = p.parent() {
                                        dialog = dialog.set_directory(parent);
                                    }
                                    if let Some(name) = p.file_name() {
                                        dialog = dialog.set_file_name(name.to_string_lossy().as_ref());
                                    }
                                }
                                if let Some(mut p) = dialog.save_file() {
                                    p.set_extension("mp4");
                                    self.output = Some(p);
                                }
                            }
                            let out_text = self
                                .output
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| "Output path will be suggested from source".into());
                            ui.add(
                                egui::Label::new(RichText::new(out_text).color(
                                    if self.output.is_some() {
                                        TEXT_PRIMARY
                                    } else {
                                        TEXT_MUTED
                                    },
                                ))
                                .truncate(),
                            );
                        });
                    });
                });

                // Encoding Settings Card
                card_frame(ui, |ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        ui.label(RichText::new("Rebuild Settings").strong().size(13.5));

                        egui::Grid::new("settings_grid")
                            .num_columns(2)
                            .spacing([16.0, 8.0])
                            .show(ui, |ui| {
                                ui.label("Encoder");
                                ui.horizontal(|ui| {
                                    let nv_label = if self.encoder_support.nvenc {
                                        "NVIDIA NVENC (detected)"
                                    } else {
                                        "NVIDIA NVENC (not detected)"
                                    };
                                    let cpu_label = if self.encoder_support.libx264 {
                                        "CPU libx264 (detected)"
                                    } else {
                                        "CPU libx264"
                                    };
                                    ui.selectable_value(&mut self.encoder, Encoder::Nvidia, nv_label);
                                    ui.selectable_value(&mut self.encoder, Encoder::Cpu, cpu_label);
                                });
                                ui.end_row();

                                ui.label(if self.encoder == Encoder::Nvidia {
                                    "Quality (CQ)"
                                } else {
                                    "Quality (CRF)"
                                });
                                ui.horizontal(|ui| {
                                    ui.add(egui::Slider::new(&mut self.quality, 14..=28));
                                    let preset_hint = if self.encoder == Encoder::Nvidia {
                                        "Preset P5 · Lower = higher quality"
                                    } else {
                                        "Preset Fast · Lower = higher quality"
                                    };
                                    ui.label(RichText::new(preset_hint).size(11.5).color(TEXT_MUTED));
                                });
                                ui.end_row();

                                ui.label("Frame rate");
                                ui.horizontal(|ui| {
                                    let selected_label = FPS_OPTIONS
                                        .iter()
                                        .find(|(v, _)| *v == self.fps)
                                        .map(|(_, l)| *l)
                                        .unwrap_or(&self.fps);
                                    egui::ComboBox::from_id_salt("fps_combo")
                                        .selected_text(selected_label)
                                        .show_ui(ui, |ui| {
                                            for (val, label) in FPS_OPTIONS {
                                                ui.selectable_value(&mut self.fps, val.to_owned(), label);
                                            }
                                        });
                                    ui.label(RichText::new("Constant FPS (original resolution)").size(11.5).color(TEXT_MUTED));
                                });
                                ui.end_row();

                                ui.label("Playback speed");
                                ui.horizontal(|ui| {
                                    let speed_label = SPEED_OPTIONS
                                        .iter()
                                        .find(|(v, _)| (*v - self.speed).abs() < 0.001)
                                        .map(|(_, l)| *l)
                                        .unwrap_or("1.00×");
                                    egui::ComboBox::from_id_salt("speed_combo")
                                        .selected_text(speed_label)
                                        .show_ui(ui, |ui| {
                                            for (val, label) in SPEED_OPTIONS {
                                                ui.selectable_value(&mut self.speed, val, label);
                                            }
                                        });
                                    ui.checkbox(&mut self.audio_sync, "Audio sync");
                                    ui.checkbox(&mut self.preserve_pitch, "Preserve pitch");
                                });
                                ui.end_row();

                                ui.label("Diagnostics");
                                ui.horizontal(|ui| {
                                    ui.checkbox(
                                        &mut self.detailed_diagnostics,
                                        "Detailed Sync Diagnostics",
                                    );
                                    ui.label(
                                        RichText::new("Writes packet/timeline reports to logs/")
                                            .size(11.5)
                                            .color(TEXT_MUTED),
                                    );
                                });
                                ui.end_row();
                            });

                        ui.label(
                            RichText::new("H.264 YUV420P · AAC 48 kHz 192 kbps stereo · 1s GOP · MP4 faststart")
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    });
                });

                // Actions & Progress Card
                card_frame(ui, |ui| {
                    ui.horizontal(|ui| {
                        let can_start = !busy
                            && self.tools_ready()
                            && self.input.is_some()
                            && self.output.is_some();

                        let primary_btn = egui::Button::new(
                            RichText::new("Rebuild MP4").color(Color32::WHITE).strong(),
                        )
                        .fill(if can_start {
                            ACCENT_RED
                        } else {
                            Color32::from_rgb(200, 150, 150)
                        })
                        .min_size(Vec2::new(116.0, 30.0));

                        if ui.add_enabled(can_start, primary_btn).clicked() {
                            self.start_rebuild();
                        }

                        if ui
                            .add_enabled(
                                busy && !self.cancel.load(Ordering::Relaxed),
                                egui::Button::new("Cancel").min_size(Vec2::new(76.0, 30.0)),
                            )
                            .clicked()
                        {
                            self.cancel.store(true, Ordering::Relaxed);
                            self.status = "Cancelling…".into();
                        }

                        let can_open_folder = self.output.as_ref().is_some_and(|p| {
                            p.parent().is_some_and(|dir| dir.is_dir())
                        });
                        if ui
                            .add_enabled(
                                can_open_folder,
                                egui::Button::new("Open output folder").min_size(Vec2::new(130.0, 30.0)),
                            )
                            .clicked()
                        {
                            if let Some(out) = &self.output {
                                open_output_folder(out);
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(&self.status).strong().color(TEXT_PRIMARY));
                        });
                    });

                    let frac = self.progress.as_ref().map(|p| p.fraction).unwrap_or(0.0);
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .show_percentage()
                            .fill(ACCENT_RED),
                    );

                    if let Some(p) = &self.progress {
                        let exp = p
                            .expected_secs
                            .map(format_clock)
                            .unwrap_or_else(|| "?".into());
                        let eta = p
                            .eta_secs
                            .map(format_clock)
                            .unwrap_or_else(|| "—".into());
                        ui.label(
                            RichText::new(format!(
                                "Processed: {} / {}  ·  Speed: {}  ·  Elapsed: {}  ·  ETA: {}  ·  Size: {}",
                                format_clock(p.processed_secs),
                                exp,
                                p.speed_text,
                                format_clock(p.elapsed_secs),
                                eta,
                                format_bytes(p.output_bytes),
                            ))
                            .size(12.0)
                            .color(TEXT_MUTED),
                        );
                    }

                    if let Some(done) = &self.completion {
                        banner(
                            ui,
                            BG_OK,
                            TEXT_OK,
                            &format!("Saved {} — {}", done.output.display(), done.summary),
                        );
                        if let Some(warn) = &done.warning {
                            banner(ui, BG_WARN, TEXT_WARN, warn);
                        }
                        if let Some(diag_dir) = &done.diagnostics_dir {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("Diagnostics saved: {}", diag_dir.display()))
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                                if ui.small_button("Open logs").clicked() {
                                    open_folder(diag_dir);
                                }
                            });
                        }
                    }

                    if let Some(err) = &self.error_message {
                        banner(ui, BG_ERR, TEXT_ERR, err);
                    }
                });

                // Dependencies & Logs
                egui::CollapsingHeader::new("FFmpeg & FFprobe Dependencies")
                    .default_open(!self.tools_ready())
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("ffmpeg:");
                                let txt = self
                                    .tools
                                    .ffmpeg
                                    .as_ref()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_else(|| "Missing".into());
                                ui.label(RichText::new(txt).size(12.0).color(
                                    if self.tools.ffmpeg.is_some() { TEXT_MUTED } else { TEXT_ERR }
                                ));
                                if ui.button("Select…").clicked() {
                                    if let Some(p) = rfd::FileDialog::new()
                                        .add_filter("Executable", &["exe"])
                                        .pick_file()
                                    {
                                        self.manual_ffmpeg = Some(p);
                                        self.refresh_tools();
                                    }
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("ffprobe:");
                                let txt = self
                                    .tools
                                    .ffprobe
                                    .as_ref()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_else(|| "Missing".into());
                                ui.label(RichText::new(txt).size(12.0).color(
                                    if self.tools.ffprobe.is_some() { TEXT_MUTED } else { TEXT_ERR }
                                ));
                                if ui.button("Select…").clicked() {
                                    if let Some(p) = rfd::FileDialog::new()
                                        .add_filter("Executable", &["exe"])
                                        .pick_file()
                                    {
                                        self.manual_ffprobe = Some(p);
                                        self.refresh_tools();
                                    }
                                }
                            });
                        });
                    });

                egui::CollapsingHeader::new("Conversion log").show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(130.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for line in &self.logs {
                                ui.monospace(line);
                            }
                        });
                });
            });

        if hovering_file {
            let rect = ctx.screen_rect();
            let painter = ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("drop_overlay"),
            ));
            painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(220, 38, 38, 24));
            painter.rect_stroke(
                rect.shrink(8.0),
                4.0,
                Stroke::new(2.0_f32, ACCENT_RED),
                egui::StrokeKind::Inside,
            );
        }
    }
}

fn card_frame(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::same(12))
        .show(ui, add_contents);
}

fn banner(ui: &mut egui::Ui, bg: Color32, fg: Color32, text: &str) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.5).color(fg));
        });
}

fn is_supported_input(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "ts" | "mts" | "m2ts" | "mp4"
                )
            })
}

fn open_folder(dir: &Path) {
    #[cfg(windows)]
    {
        if dir.is_dir() {
            let _ = Command::new("explorer").arg(dir).spawn();
        }
    }
    #[cfg(not(windows))]
    {
        if dir.is_dir() {
            let _ = Command::new("xdg-open").arg(dir).spawn();
        }
    }
}

fn open_output_folder(output: &Path) {
    #[cfg(windows)]
    {
        if output.is_file() {
            let _ = Command::new("explorer")
                .arg(format!("/select,{}", output.display()))
                .spawn();
        } else if let Some(parent) = output.parent() {
            let _ = Command::new("explorer").arg(parent).spawn();
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(parent) = output.parent() {
            let _ = Command::new("xdg-open").arg(parent).spawn();
        }
    }
}
