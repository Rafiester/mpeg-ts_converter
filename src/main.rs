#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod components;
mod diagnostics;
mod pipeline;
mod theme;

use components::{
    app_icon_badge, compact_toolbar_button, form_label, metadata_chip, paint_drop_overlay,
    path_field, primary_button, secondary_button, section_card, segmented_option, semantic_banner,
    semantic_log_layout, status_badge, thin_progress_bar, validation_row, SemanticTone,
};
use diagnostics::{build_consolidated_diagnostics_report, export_diagnostics_zip};
use eframe::egui::{self, Align, CornerRadius, Layout, Margin, RichText, Stroke, Vec2};
use pipeline::{
    detect_encoders, detect_tools, format_bytes, format_clock, hidden_command, probe_source,
    rebuild, CompletionInfo, Encoder, EncoderSupport, Job, ProgressUpdate, SourceInfo, ToolPaths,
    VerificationResults, WorkerEvent,
};
use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use theme::*;

const MAX_VISIBLE_LOG_LINES: usize = 400;
const MAX_CLIPBOARD_BYTES: usize = 8 * 1024 * 1024; // 8 MB safe clipboard cap
const TWO_COLUMN_BREAKPOINT: f32 = 860.0;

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
            .with_inner_size([1120.0, 760.0])
            .with_min_inner_size([800.0, 600.0]),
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
    quality_input: String,
    speed: f64,
    audio_sync: bool,
    preserve_pitch: bool,
    detailed_diagnostics: bool,
    full_decode_verify: bool,

    manual_ffmpeg: Option<PathBuf>,
    manual_ffprobe: Option<PathBuf>,
    tools: ToolPaths,
    ffmpeg_ver_short: Option<String>,
    ffprobe_ver_short: Option<String>,

    status: String,
    progress: Option<ProgressUpdate>,
    completion: Option<CompletionInfo>,
    error_message: Option<String>,

    // Bounded visible log buffer + complete on-disk log tracking
    log_lines: VecDeque<String>,
    visible_log_text: String,
    total_log_lines: usize,
    full_log_path: Option<PathBuf>,
    last_command: Option<String>,
    last_version: Option<String>,
    last_filter_graph: Option<String>,
    last_input_format: Option<String>,
    last_raw_src_v_dur: Option<String>,
    last_raw_src_a_dur: Option<String>,
    last_parsed_src_v_dur: Option<f64>,
    last_parsed_src_a_dur: Option<f64>,
    last_demuxer_mitigation: Option<String>,
    last_diag_dir: Option<PathBuf>,

    log_word_wrap: bool,
    log_auto_scroll: bool,
    log_expanded: bool,
    action_feedback: Option<(String, bool, Instant)>,
    zip_rx: Option<Receiver<Result<PathBuf, String>>>,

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
        let ffmpeg_ver_short = tools.ffmpeg.as_deref().and_then(read_short_version);
        let ffprobe_ver_short = tools.ffprobe.as_deref().and_then(read_short_version);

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
            quality_input: "19".into(),
            speed: 1.0,
            audio_sync: true,
            preserve_pitch: true,
            detailed_diagnostics: false,
            full_decode_verify: false,
            manual_ffmpeg: None,
            manual_ffprobe: None,
            tools,
            ffmpeg_ver_short,
            ffprobe_ver_short,
            status: "Ready".into(),
            progress: None,
            completion: None,
            error_message: None,
            log_lines: VecDeque::new(),
            visible_log_text: String::new(),
            total_log_lines: 0,
            full_log_path: None,
            last_command: None,
            last_version: None,
            last_filter_graph: None,
            last_input_format: None,
            last_raw_src_v_dur: None,
            last_raw_src_a_dur: None,
            last_parsed_src_v_dur: None,
            last_parsed_src_a_dur: None,
            last_demuxer_mitigation: None,
            last_diag_dir: None,
            log_word_wrap: true,
            log_auto_scroll: true,
            log_expanded: false,
            action_feedback: None,
            zip_rx: None,
            worker_rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            close_pending: false,
        }
    }

    fn set_feedback(&mut self, msg: impl Into<String>, is_error: bool) {
        self.action_feedback = Some((msg.into(), is_error, Instant::now()));
    }

    fn settings_summary(&self) -> String {
        format!(
            "{} | {}={} | FPS={} | Speed={:.2}x | AudioSync={} | PreservePitch={} | DetailedSyncDiagnostics={} | FullDecodeVerify={}",
            self.encoder.label(),
            if self.encoder == Encoder::Nvidia { "CQ" } else { "CRF" },
            self.quality,
            self.fps,
            self.speed,
            self.audio_sync,
            self.preserve_pitch,
            self.detailed_diagnostics,
            self.full_decode_verify
        )
    }

    fn rebuild_visible_log_text(&mut self) {
        self.visible_log_text.clear();
        for (i, line) in self.log_lines.iter().enumerate() {
            if i > 0 {
                self.visible_log_text.push('\n');
            }
            self.visible_log_text.push_str(line);
        }
    }

    fn read_complete_log(&self) -> Result<String, String> {
        if let Some(path) = &self.full_log_path {
            if path.is_file() {
                let meta = fs::metadata(path).map_err(|e| e.to_string())?;
                if meta.len() as usize > MAX_CLIPBOARD_BYTES {
                    return Err(format!(
                        "Complete log is {} (exceeds {} MB clipboard limit). Use 'Save Logs' instead.",
                        format_bytes(meta.len()),
                        MAX_CLIPBOARD_BYTES / (1024 * 1024)
                    ));
                }
                return fs::read_to_string(path)
                    .map_err(|e| format!("Failed to read log file: {e}"));
            }
        }
        Ok(self.visible_log_text.clone())
    }

    fn copy_all_logs(&mut self, ctx: &egui::Context) {
        match self.read_complete_log() {
            Ok(text) if text.is_empty() => {
                self.set_feedback("No log entries to copy.", false);
            }
            Ok(text) => {
                if text.len() > MAX_CLIPBOARD_BYTES {
                    self.set_feedback(
                        "Log exceeds 8 MB clipboard limit. Use 'Save Logs' instead.",
                        true,
                    );
                } else {
                    ctx.copy_text(text);
                    self.set_feedback(
                        format!(
                            "Copied complete log ({} lines) to clipboard.",
                            self.total_log_lines
                        ),
                        false,
                    );
                }
            }
            Err(e) => self.set_feedback(e, true),
        }
    }

    fn save_logs_to_file(&mut self) {
        let Some(dest) = rfd::FileDialog::new()
            .add_filter("Text Log", &["txt", "log"])
            .set_file_name("ts-rebuild-log.txt")
            .save_file()
        else {
            return;
        };

        let res = if let Some(src) = &self.full_log_path {
            if src.is_file() {
                fs::copy(src, &dest).map(|_| ()).map_err(|e| e.to_string())
            } else {
                fs::write(&dest, &self.visible_log_text).map_err(|e| e.to_string())
            }
        } else {
            fs::write(&dest, &self.visible_log_text).map_err(|e| e.to_string())
        };

        match res {
            Ok(()) => self.set_feedback(format!("Saved logs to {}", dest.display()), false),
            Err(e) => self.set_feedback(format!("Failed to save logs: {e}"), true),
        }
    }

    fn build_diagnostics_text(&self) -> String {
        let src_summary = self.source_info.as_ref().map(|s| s.summary(self.speed));
        let comp_summary = self.completion.as_ref().map(|c| c.summary.as_str());
        let warning = self.completion.as_ref().and_then(|c| c.warning.as_deref());
        let diag_dir = self
            .completion
            .as_ref()
            .and_then(|c| c.diagnostics_dir.as_deref())
            .or(self.last_diag_dir.as_deref());
        let full_log = self
            .completion
            .as_ref()
            .map(|c| c.full_log_path.as_path())
            .or(self.full_log_path.as_deref());
        let cmd = self
            .completion
            .as_ref()
            .map(|c| c.ffmpeg_command.as_str())
            .or(self.last_command.as_deref());
        let ver = self
            .completion
            .as_ref()
            .map(|c| c.ffmpeg_version.as_str())
            .or(self.last_version.as_deref());
        let fg = self
            .completion
            .as_ref()
            .map(|c| c.filter_graph.as_str())
            .or(self.last_filter_graph.as_deref());
        let input_format = self
            .completion
            .as_ref()
            .map(|c| c.input_format.as_str())
            .or(self.last_input_format.as_deref());
        let raw_src_v_dur = self
            .completion
            .as_ref()
            .and_then(|c| c.raw_src_v_dur.as_deref())
            .or(self.last_raw_src_v_dur.as_deref());
        let raw_src_a_dur = self
            .completion
            .as_ref()
            .and_then(|c| c.raw_src_a_dur.as_deref())
            .or(self.last_raw_src_a_dur.as_deref());
        let parsed_src_v_dur = self
            .completion
            .as_ref()
            .and_then(|c| c.parsed_src_v_dur)
            .or(self.last_parsed_src_v_dur);
        let parsed_src_a_dur = self
            .completion
            .as_ref()
            .and_then(|c| c.parsed_src_a_dur)
            .or(self.last_parsed_src_a_dur);
        let raw_out_v_dur = self
            .completion
            .as_ref()
            .and_then(|c| c.raw_out_v_dur.as_deref());
        let raw_out_a_dur = self
            .completion
            .as_ref()
            .and_then(|c| c.raw_out_a_dur.as_deref());
        let parsed_out_v_dur = self.completion.as_ref().and_then(|c| c.parsed_out_v_dur);
        let parsed_out_a_dur = self.completion.as_ref().and_then(|c| c.parsed_out_a_dur);
        let demuxer_mitigation = self
            .completion
            .as_ref()
            .and_then(|c| c.demuxer_mitigation.as_deref())
            .or(self.last_demuxer_mitigation.as_deref());

        build_consolidated_diagnostics_report(
            self.input.as_deref(),
            self.output.as_deref(),
            input_format,
            &self.settings_summary(),
            &self.status,
            src_summary.as_deref(),
            cmd,
            ver,
            fg,
            raw_src_v_dur,
            raw_src_a_dur,
            parsed_src_v_dur,
            parsed_src_a_dur,
            raw_out_v_dur,
            raw_out_a_dur,
            parsed_out_v_dur,
            parsed_out_a_dur,
            demuxer_mitigation,
            self.completion.as_ref().map(|c| &c.verification),
            comp_summary,
            warning,
            self.error_message.as_deref(),
            diag_dir,
            full_log,
        )
    }

    fn copy_diagnostics(&mut self, ctx: &egui::Context) {
        let report = self.build_diagnostics_text();
        if report.len() > MAX_CLIPBOARD_BYTES {
            self.set_feedback(
                "Diagnostics exceed 8 MB clipboard limit. Use 'Export ZIP' instead.",
                true,
            );
            return;
        }
        ctx.copy_text(report);
        self.set_feedback("Copied consolidated diagnostics to clipboard.", false);
    }

    fn export_zip(&mut self) {
        let Some(dest) = rfd::FileDialog::new()
            .add_filter("ZIP Archive", &["zip"])
            .set_file_name("ts-rebuild-diagnostics.zip")
            .save_file()
        else {
            return;
        };

        let diag_dir = self
            .completion
            .as_ref()
            .and_then(|c| c.diagnostics_dir.clone())
            .or_else(|| self.last_diag_dir.clone());
        let full_log = self
            .completion
            .as_ref()
            .map(|c| c.full_log_path.clone())
            .or_else(|| self.full_log_path.clone());
        let report = self.build_diagnostics_text();

        let (tx, rx) = mpsc::channel();
        self.zip_rx = Some(rx);
        self.set_feedback("Packaging diagnostics ZIP…", false);
        thread::spawn(move || {
            let res =
                export_diagnostics_zip(diag_dir.as_deref(), full_log.as_deref(), &report, &dest)
                    .map(|_| dest);
            let _ = tx.send(res);
        });
    }

    fn refresh_tools(&mut self) {
        self.tools = detect_tools(
            self.manual_ffmpeg.as_deref(),
            self.manual_ffprobe.as_deref(),
        );
        self.ffmpeg_ver_short = self.tools.ffmpeg.as_deref().and_then(read_short_version);
        self.ffprobe_ver_short = self.tools.ffprobe.as_deref().and_then(read_short_version);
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
        if self.worker_rx.is_some() {
            return;
        }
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
            full_decode_verify: self.full_decode_verify,
            ffmpeg_path: ffmpeg,
            ffprobe_path: ffprobe,
        };

        self.log_lines.clear();
        self.visible_log_text.clear();
        self.total_log_lines = 0;
        self.full_log_path = None;
        self.last_command = None;
        self.last_version = None;
        self.last_filter_graph = None;
        self.last_input_format = None;
        self.last_raw_src_v_dur = None;
        self.last_raw_src_a_dur = None;
        self.last_parsed_src_v_dur = None;
        self.last_parsed_src_a_dur = None;
        self.last_demuxer_mitigation = None;
        self.last_diag_dir = None;
        self.completion = None;
        self.error_message = None;
        self.log_auto_scroll = true;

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
            status_text: "Converting".into(),
        });
        self.status = "Converting".into();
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

        if let Some(rx) = &self.zip_rx {
            if let Ok(res) = rx.try_recv() {
                self.zip_rx = None;
                match res {
                    Ok(p) => self.set_feedback(format!("Exported ZIP to {}", p.display()), false),
                    Err(e) => self.set_feedback(e, true),
                }
            }
        }

        if let Some(rx) = &self.worker_rx {
            let events: Vec<_> = rx.try_iter().collect();
            let mut log_dirty = false;
            for ev in events {
                match ev {
                    WorkerEvent::Info(line) => {
                        self.total_log_lines += 1;
                        if self.log_lines.len() >= MAX_VISIBLE_LOG_LINES {
                            self.log_lines.pop_front();
                        }
                        self.log_lines.push_back(line);
                        log_dirty = true;
                    }
                    WorkerEvent::LogFile(path) => {
                        if let Some(parent) = path.parent() {
                            if parent.file_name().is_some()
                                && path.file_name().is_some_and(|n| n == "ffmpeg_stderr.log")
                            {
                                self.last_diag_dir = Some(parent.to_path_buf());
                            }
                        }
                        self.full_log_path = Some(path);
                    }
                    WorkerEvent::CommandInfo {
                        command,
                        version,
                        filter_graph,
                        input_format,
                        raw_src_v_dur,
                        raw_src_a_dur,
                        parsed_src_v_dur,
                        parsed_src_a_dur,
                        demuxer_mitigation,
                    } => {
                        self.last_command = Some(command);
                        self.last_version = Some(version);
                        self.last_filter_graph = Some(filter_graph);
                        self.last_input_format = Some(input_format);
                        self.last_raw_src_v_dur = raw_src_v_dur;
                        self.last_raw_src_a_dur = raw_src_a_dur;
                        self.last_parsed_src_v_dur = parsed_src_v_dur;
                        self.last_parsed_src_a_dur = parsed_src_a_dur;
                        self.last_demuxer_mitigation = demuxer_mitigation;
                    }
                    WorkerEvent::Progress(p) => {
                        self.status = p.status_text.clone();
                        self.progress = Some(p);
                    }
                    WorkerEvent::Done(res) => {
                        self.worker_rx = None;
                        match res {
                            Ok(info) => {
                                let source_warn = info
                                    .verification
                                    .source_container_integrity
                                    .to_ascii_lowercase()
                                    .contains("malformed");
                                let final_status = if info.warning.is_some() {
                                    "Completed with warning"
                                } else if source_warn {
                                    "Completed with source warning"
                                } else {
                                    "Completed"
                                };
                                self.status = final_status.into();
                                if let Some(p) = &mut self.progress {
                                    p.fraction = 1.0;
                                    p.status_text = final_status.into();
                                }
                                self.full_log_path = Some(info.full_log_path.clone());
                                if let Some(d) = &info.diagnostics_dir {
                                    self.last_diag_dir = Some(d.clone());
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
            if log_dirty {
                self.rebuild_visible_log_text();
            }
        }
    }

    // ── Header ───────────────────────────────────────────────────────────────
    fn render_header(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = SPACE_MD;
            app_icon_badge(ui);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(
                    RichText::new("TS Rebuild")
                        .size(FONT_APP_TITLE)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new("Media conversion & recovery utility")
                        .size(FONT_SECONDARY)
                        .color(TEXT_MUTED),
                );
            });

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                        .size(FONT_SECONDARY)
                        .color(TEXT_MUTED),
                );
                ui.label(RichText::new("•").size(FONT_SECONDARY).color(BORDER_HOVER));
                if self.tools_ready() {
                    status_badge(ui, SemanticTone::Passed, "FFmpeg Ready");
                } else {
                    status_badge(ui, SemanticTone::Failed, "FFmpeg Missing");
                }
            });
        });
    }

    // ── Left Column Sections ─────────────────────────────────────────────────
    fn render_source_output_card(&mut self, ui: &mut egui::Ui, busy: bool) {
        section_card(
            ui,
            "Source & Output",
            Some("Drop a .ts, .mts, .m2ts, or .mp4 file anywhere in the window"),
            |_| {},
            |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    let btn_w = 96.0;
                    let label_w = 72.0;

                    // Source row
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(label_w, CONTROL_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| form_label(ui, "Source file", None),
                        );
                        let field_w = (ui.available_width() - btn_w - SPACE_SM - 20.0).max(120.0);
                        let input_str = self.input.as_ref().map(|p| p.display().to_string());
                        path_field(
                            ui,
                            input_str.as_deref(),
                            "Drop a recording or click Browse…",
                            field_w,
                        );
                        if secondary_button(ui, "Browse…", !busy, btn_w).clicked() {
                            if let Some(p) = rfd::FileDialog::new()
                                .add_filter("Video", &["ts", "mts", "m2ts", "mp4"])
                                .pick_file()
                            {
                                self.select_input(p);
                            }
                        }
                    });

                    // Compact metadata chips row
                    if self.probing {
                        ui.add_space(SPACE_XS);
                        ui.horizontal(|ui| {
                            ui.add_space(label_w + SPACE_SM);
                            ui.label(
                                RichText::new("Inspecting source metadata…")
                                    .size(FONT_SECONDARY)
                                    .color(TEXT_MUTED),
                            );
                        });
                    } else if let Some(info) = &self.source_info {
                        ui.add_space(SPACE_XS);
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(label_w + SPACE_SM);
                            metadata_chip(ui, &format!("{} × {}", info.width, info.height), false);
                            metadata_chip(ui, &info.video_codec.to_uppercase(), true);
                            metadata_chip(ui, &format!("{:.3} FPS", info.fps_hz), false);
                            let audio_chip = match &info.audio_codec {
                                Some(c) => c.to_uppercase(),
                                None => "Video only".into(),
                            };
                            metadata_chip(ui, &audio_chip, false);
                            if let Some(dur) = info.duration_secs {
                                metadata_chip(ui, &format_clock(dur / self.speed), false);
                            }
                            if let Some(sz) = info.file_size_bytes {
                                metadata_chip(ui, &format_bytes(sz), false);
                            }
                        });
                    } else if let Some(err) = &self.probe_error {
                        ui.add_space(SPACE_XS);
                        ui.horizontal(|ui| {
                            ui.add_space(label_w + SPACE_SM);
                            ui.label(RichText::new(err).size(FONT_SECONDARY).color(ERROR_TEXT));
                        });
                    }

                    ui.add_space(SPACE_SM);

                    // Output row
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(label_w, CONTROL_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| form_label(ui, "Output file", None),
                        );
                        let field_w = (ui.available_width() - btn_w - SPACE_SM - 20.0).max(120.0);
                        let out_str = self.output.as_ref().map(|p| p.display().to_string());
                        path_field(
                            ui,
                            out_str.as_deref(),
                            "Suggested automatically from source",
                            field_w,
                        );
                        if secondary_button(ui, "Save as…", !busy, btn_w).clicked() {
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
                    });
                });
            },
        );
    }

    fn render_settings_card(&mut self, ui: &mut egui::Ui, busy: bool) {
        section_card(
            ui,
            "Rebuild Settings",
            Some("Configure video encoder, rate control, timing, and diagnostics"),
            |_| {},
            |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    egui::Grid::new("settings_grid_v2")
                        .num_columns(2)
                        .spacing([14.0, 10.0])
                        .min_col_width(104.0)
                        .show(ui, |ui| {
                            // Encoder segmented control
                            form_label(
                                ui,
                                "Encoder",
                                Some("Hardware NVENC is preferred when detected; CPU libx264 is always available as fallback."),
                            );
                            ui.horizontal_wrapped(|ui| {
                                let nv_avail = self.encoder_support.nvenc;
                                let cpu_avail = self.encoder_support.libx264 || !nv_avail;
                                if segmented_option(
                                    ui,
                                    self.encoder == Encoder::Nvidia,
                                    !busy && nv_avail,
                                    "NVIDIA NVENC",
                                    Some(if nv_avail { "Ready" } else { "Unavailable" }),
                                )
                                .clicked()
                                {
                                    self.encoder = Encoder::Nvidia;
                                }
                                if segmented_option(
                                    ui,
                                    self.encoder == Encoder::Cpu,
                                    !busy && cpu_avail,
                                    "CPU libx264",
                                    Some(if self.encoder_support.libx264 {
                                        "Ready"
                                    } else {
                                        "Fallback"
                                    }),
                                )
                                .clicked()
                                {
                                    self.encoder = Encoder::Cpu;
                                }
                            });
                            ui.end_row();

                            // Quality slider + editable numeric input (scroll-wheel safe)
                            let q_label = if self.encoder == Encoder::Nvidia {
                                "Quality (CQ)"
                            } else {
                                "Quality (CRF)"
                            };
                            form_label(
                                ui,
                                q_label,
                                Some("Constant quality factor (14–28). Lower values produce higher visual quality and larger files."),
                            );
                            ui.horizontal_wrapped(|ui| {
                                let prev_q = self.quality;
                                ui.add(
                                    egui::Slider::new(&mut self.quality, 14..=28)
                                        .show_value(false),
                                );
                                if self.quality != prev_q {
                                    self.quality_input = self.quality.to_string();
                                }

                                let edit_resp = ui.add_sized(
                                    Vec2::new(48.0, 28.0),
                                    egui::TextEdit::singleline(&mut self.quality_input)
                                        .horizontal_align(Align::Center),
                                );
                                if edit_resp.changed() {
                                    if let Ok(v) = self.quality_input.trim().parse::<u32>() {
                                        if (14..=28).contains(&v) {
                                            self.quality = v;
                                        }
                                    }
                                }
                                if edit_resp.lost_focus() {
                                    let clamped = self
                                        .quality_input
                                        .trim()
                                        .parse::<u32>()
                                        .unwrap_or(self.quality)
                                        .clamp(14, 28);
                                    self.quality = clamped;
                                    self.quality_input = clamped.to_string();
                                }

                                let preset_hint = if self.encoder == Encoder::Nvidia {
                                    "Preset P5 · Lower = higher quality"
                                } else {
                                    "Preset Fast · Lower = higher quality"
                                };
                                ui.label(
                                    RichText::new(preset_hint)
                                        .size(FONT_SECONDARY)
                                        .color(TEXT_MUTED),
                                );
                            });
                            ui.end_row();

                            // Frame rate dropdown
                            form_label(
                                ui,
                                "Frame rate",
                                Some("Enforces constant frame rate (CFR) while preserving original resolution."),
                            );
                            ui.horizontal_wrapped(|ui| {
                                let selected_label = FPS_OPTIONS
                                    .iter()
                                    .find(|(v, _)| *v == self.fps)
                                    .map(|(_, l)| *l)
                                    .unwrap_or(&self.fps);
                                egui::ComboBox::from_id_salt("fps_combo_v2")
                                    .width(132.0)
                                    .selected_text(selected_label)
                                    .show_ui(ui, |ui| {
                                        for (val, label) in FPS_OPTIONS {
                                            ui.selectable_value(
                                                &mut self.fps,
                                                val.to_owned(),
                                                label,
                                            );
                                        }
                                    });
                                ui.label(
                                    RichText::new("Constant FPS · Original resolution")
                                        .size(FONT_SECONDARY)
                                        .color(TEXT_MUTED),
                                );
                            });
                            ui.end_row();

                            // Playback speed
                            form_label(
                                ui,
                                "Playback speed",
                                Some("Scales video PTS and audio tempo together in a single re-encode pass."),
                            );
                            ui.horizontal_wrapped(|ui| {
                                let speed_label = SPEED_OPTIONS
                                    .iter()
                                    .find(|(v, _)| (*v - self.speed).abs() < 0.001)
                                    .map(|(_, l)| *l)
                                    .unwrap_or("1.00×");
                                egui::ComboBox::from_id_salt("speed_combo_v2")
                                    .width(132.0)
                                    .selected_text(speed_label)
                                    .show_ui(ui, |ui| {
                                        for (val, label) in SPEED_OPTIONS {
                                            ui.selectable_value(&mut self.speed, val, label);
                                        }
                                    });
                            });
                            ui.end_row();

                            // Audio settings
                            form_label(ui, "Audio", None);
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut self.audio_sync, "Audio synchronization")
                                    .on_hover_text(
                                        "Enables asynchronous audio resampling to compensate for timestamp drift and gaps.",
                                    );
                                ui.checkbox(&mut self.preserve_pitch, "Preserve pitch")
                                    .on_hover_text(
                                        "Uses chained FFmpeg atempo filters to keep natural voice pitch at speeds above 1.00×.",
                                    );
                            });
                            ui.end_row();
                        });

                    ui.add_space(SPACE_SM);
                    ui.separator();
                    ui.add_space(SPACE_XS);

                    // Compact Diagnostics subsection
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new("Diagnostics")
                                .size(FONT_SECONDARY)
                                .strong()
                                .color(TEXT_SECONDARY),
                        );
                        ui.checkbox(&mut self.detailed_diagnostics, "Detailed Sync Diagnostics")
                            .on_hover_text(
                                "Writes packet CSVs, JSON metadata, transport/sample-table reports, and full FFmpeg info logs to logs/.",
                            );
                        ui.checkbox(&mut self.full_decode_verify, "Full Output Decode Verification")
                            .on_hover_text(
                                "Fully decodes the rebuilt MP4 to null after conversion to verify zero decoding errors.",
                            );
                    });
                    ui.label(
                        RichText::new(
                            "Detailed diagnostics and full decode verification may increase processing time on long recordings.",
                        )
                        .size(11.5)
                        .color(TEXT_MUTED),
                    );

                    ui.add_space(SPACE_SM);

                    // Compact read-only technical summary
                    ui.label(
                        RichText::new(
                            "Output format: H.264 · YUV420P · AAC 48 kHz · 192 kbps · MP4 Faststart",
                        )
                        .size(FONT_SECONDARY)
                        .color(TEXT_MUTED),
                    );
                });
            },
        );
    }

    fn render_progress_actions_card(&mut self, ui: &mut egui::Ui, busy: bool) {
        let state_tone = self.current_state_tone(busy);
        let state_label = self.status.clone();

        section_card(
            ui,
            "Conversion Progress",
            None,
            |ui| {
                status_badge(ui, state_tone, &state_label);
            },
            |ui| {
                // Progress bar + percentage
                let frac = self.progress.as_ref().map(|p| p.fraction).unwrap_or(0.0);
                let bar_color = if self.error_message.is_some() {
                    ERROR_TEXT
                } else if !busy && self.completion.is_some() {
                    SUCCESS_BAR
                } else {
                    PRIMARY
                };

                ui.horizontal(|ui| {
                    let pct_w = 44.0;
                    let bar_w = (ui.available_width() - pct_w - SPACE_SM).max(80.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(bar_w, 16.0),
                        Layout::left_to_right(Align::Center),
                        |ui| thin_progress_bar(ui, frac, bar_color),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{:.0}%", frac * 100.0))
                                .size(FONT_SECONDARY)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                    });
                });

                ui.add_space(SPACE_SM);

                // Responsive metrics grid
                let (processed_str, speed_str, elapsed_str, eta_str, size_str) =
                    if let Some(p) = &self.progress {
                        let exp = p
                            .expected_secs
                            .map(format_clock)
                            .unwrap_or_else(|| "—".into());
                        (
                            format!("{} / {}", format_clock(p.processed_secs), exp),
                            if p.speed_text.is_empty() {
                                "—".into()
                            } else {
                                p.speed_text.clone()
                            },
                            format_clock(p.elapsed_secs),
                            p.eta_secs.map(format_clock).unwrap_or_else(|| "—".into()),
                            if p.output_bytes > 0 {
                                format_bytes(p.output_bytes)
                            } else {
                                "—".into()
                            },
                        )
                    } else {
                        ("—".into(), "—".into(), "—".into(), "—".into(), "—".into())
                    };

                egui::Frame::new()
                    .fill(BG_SURFACE_ALT)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .corner_radius(CornerRadius::same(CONTROL_RADIUS))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 18.0;
                            metric_item(ui, "Processed", &processed_str);
                            metric_item(ui, "Speed", &speed_str);
                            metric_item(ui, "Elapsed", &elapsed_str);
                            metric_item(ui, "ETA", &eta_str);
                            metric_item(ui, "Output Size", &size_str);
                        });
                    });

                if let Some(err) = &self.error_message {
                    ui.add_space(SPACE_SM);
                    semantic_banner(ui, SemanticTone::Failed, "Conversion failed", Some(err));
                }

                ui.add_space(SPACE_MD);

                // Action toolbar
                ui.horizontal_wrapped(|ui| {
                    let can_start = !busy
                        && self.tools_ready()
                        && self.input.is_some()
                        && self.output.is_some();

                    if primary_button(ui, "Rebuild MP4", can_start).clicked() {
                        self.start_rebuild();
                    }

                    let can_cancel = busy && !self.cancel.load(Ordering::Relaxed);
                    if secondary_button(ui, "Cancel", can_cancel, 82.0).clicked() {
                        self.cancel.store(true, Ordering::Relaxed);
                        self.status = "Cancelling…".into();
                    }

                    let can_open_folder = self
                        .output
                        .as_ref()
                        .is_some_and(|p| p.parent().is_some_and(|dir| dir.is_dir()));
                    if secondary_button(ui, "Open output folder", can_open_folder, 134.0).clicked()
                    {
                        if let Some(out) = &self.output {
                            open_output_folder(out);
                        }
                    }
                });
            },
        );
    }

    // ── Right Column Sections ────────────────────────────────────────────────
    fn render_validation_card(&self, ui: &mut egui::Ui, busy: bool) {
        section_card(
            ui,
            "Validation Summary",
            Some("Separate source container, output container, decoding, and timeline checks"),
            |ui| {
                if busy {
                    status_badge(ui, SemanticTone::Processing, &self.status);
                } else if let Some(done) = &self.completion {
                    let (tone, lbl) = overall_validation_badge(done);
                    status_badge(ui, tone, lbl);
                }
            },
            |ui| {
                if busy {
                    semantic_banner(
                        ui,
                        SemanticTone::Processing,
                        &format!("{}…", self.status),
                        Some("Validation checks run automatically once encoding completes."),
                    );
                    return;
                }

                let Some(done) = &self.completion else {
                    egui::Frame::new()
                        .fill(BG_SURFACE_ALT)
                        .stroke(Stroke::new(1.0_f32, BORDER))
                        .corner_radius(CornerRadius::same(CONTROL_RADIUS))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new("No validation results yet.")
                                    .size(FONT_BODY)
                                    .color(TEXT_SECONDARY),
                            );
                            ui.label(
                                RichText::new(
                                    "Select a source recording and click Rebuild MP4 to inspect source and output integrity.",
                                )
                                .size(FONT_SECONDARY)
                                .color(TEXT_MUTED),
                            );
                        });
                    return;
                };

                let v = &done.verification;
                let source_malformed = v
                    .source_container_integrity
                    .to_ascii_lowercase()
                    .contains("malformed");
                let output_clean = v.output_container_integrity.starts_with("Clean")
                    || v.output_container_integrity.starts_with("Valid");

                // Overall semantic banner
                if source_malformed && output_clean && done.warning.is_none() {
                    semantic_banner(
                        ui,
                        SemanticTone::Warning,
                        "Completed with source warning",
                        Some("The rebuilt MP4 passed container validation. The original recording contains a malformed sample index."),
                    );
                } else if let Some(warn) = &done.warning {
                    semantic_banner(
                        ui,
                        SemanticTone::Warning,
                        "Completed with warning",
                        Some(warn),
                    );
                } else {
                    let out_name = done
                        .output
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| done.output.display().to_string());
                    semantic_banner(ui, SemanticTone::Passed, &out_name, Some(&done.summary));
                }

                ui.add_space(SPACE_SM);

                // Structured 5-row validation list with strict semantic badges
                render_validation_rows(ui, v);

                if let Some(diag_dir) = &done.diagnostics_dir {
                    ui.add_space(SPACE_SM);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("Diagnostics folder: {}", diag_dir.display()))
                                .size(FONT_SECONDARY)
                                .color(TEXT_MUTED),
                        );
                        if compact_toolbar_button(ui, "Open folder", true).clicked() {
                            open_folder(diag_dir);
                        }
                    });
                }
            },
        );
    }

    fn render_log_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut toggle_expand = false;
        section_card(
            ui,
            "Conversion Log",
            Some("Read-only developer console · Complete raw log streamed to disk"),
            |ui| {
                if compact_toolbar_button(ui, "Expand", true).clicked() {
                    toggle_expand = true;
                }
            },
            |ui| {
                self.render_log_toolbar(ui, ctx, false);
                ui.add_space(SPACE_XS);
                self.render_log_viewer(ui, "inline_log_scroll_v2", 220.0);
            },
        );
        if toggle_expand {
            self.log_expanded = !self.log_expanded;
        }
    }

    fn render_dependencies_card(&mut self, ui: &mut egui::Ui, busy: bool) {
        let ready = self.tools_ready();
        egui::Frame::new()
            .fill(BG_SURFACE)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(CARD_RADIUS))
            .inner_margin(Margin::same(SPACE_LG as i8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::CollapsingHeader::new(
                    RichText::new("FFmpeg & FFprobe Dependencies")
                        .size(FONT_SECTION_TITLE)
                        .strong()
                        .color(TEXT_PRIMARY),
                )
                .default_open(!ready)
                .show(ui, |ui| {
                    ui.add_space(SPACE_XS);
                    ui.add_enabled_ui(!busy, |ui| {
                        self.render_dependency_row(ui, "FFmpeg", true, busy);
                        ui.add_space(SPACE_XS);
                        self.render_dependency_row(ui, "FFprobe", false, busy);
                    });
                });
            });
    }

    fn render_dependency_row(
        &mut self,
        ui: &mut egui::Ui,
        label: &str,
        is_ffmpeg: bool,
        busy: bool,
    ) {
        let (path_opt, ver_opt) = if is_ffmpeg {
            (self.tools.ffmpeg.clone(), self.ffmpeg_ver_short.clone())
        } else {
            (self.tools.ffprobe.clone(), self.ffprobe_ver_short.clone())
        };

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(label)
                    .size(FONT_BODY)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            if path_opt.is_some() {
                status_badge(
                    ui,
                    SemanticTone::Passed,
                    ver_opt.as_deref().unwrap_or("Detected"),
                );
            } else {
                status_badge(ui, SemanticTone::Failed, "Missing");
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if compact_toolbar_button(ui, "Select…", !busy).clicked() {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter("Executable", &["exe"])
                        .pick_file()
                    {
                        if is_ffmpeg {
                            self.manual_ffmpeg = Some(p);
                        } else {
                            self.manual_ffprobe = Some(p);
                        }
                        self.refresh_tools();
                    }
                }
            });
        });

        let path_text = path_opt
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Not found in app folder, bin/, or PATH".into());
        let resp = ui.add(
            egui::Label::new(RichText::new(&path_text).size(FONT_SECONDARY).color(
                if path_opt.is_some() {
                    TEXT_MUTED
                } else {
                    ERROR_TEXT
                },
            ))
            .truncate(),
        );
        if path_opt.is_some() {
            resp.on_hover_text(path_text);
        }
    }

    fn render_log_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, in_expanded: bool) {
        let has_logs = !self.visible_log_text.is_empty() || self.full_log_path.is_some();
        let diag_dir = self
            .completion
            .as_ref()
            .and_then(|c| c.diagnostics_dir.clone())
            .or_else(|| self.last_diag_dir.clone());
        let can_zip = self.zip_rx.is_none() && (diag_dir.is_some() || has_logs);
        let wide_toolbar = ui.available_width() >= 480.0 || in_expanded;

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);

            if compact_toolbar_button(ui, "Copy All", has_logs)
                .on_hover_text("Copy complete raw conversion log from disk")
                .clicked()
            {
                self.copy_all_logs(ctx);
            }

            if compact_toolbar_button(ui, "Copy Diagnostics", true)
                .on_hover_text("Copy consolidated metadata, command, and validation report")
                .clicked()
            {
                self.copy_diagnostics(ctx);
            }

            if compact_toolbar_button(ui, "Save Logs", has_logs)
                .on_hover_text("Export complete conversion log to a TXT file")
                .clicked()
            {
                self.save_logs_to_file();
            }

            if wide_toolbar {
                if compact_toolbar_button(ui, "Open Logs Folder", diag_dir.is_some()).clicked() {
                    if let Some(d) = &diag_dir {
                        open_folder(d);
                    }
                }
                if compact_toolbar_button(ui, "Export ZIP", can_zip).clicked() {
                    self.export_zip();
                }
                ui.checkbox(&mut self.log_word_wrap, "Wrap");
                ui.checkbox(&mut self.log_auto_scroll, "Auto-scroll");
            } else {
                ui.menu_button(
                    RichText::new("More ▾")
                        .size(FONT_SECONDARY)
                        .color(TEXT_SECONDARY),
                    |ui| {
                        if ui
                            .add_enabled(diag_dir.is_some(), egui::Button::new("Open Logs Folder"))
                            .clicked()
                        {
                            if let Some(d) = &diag_dir {
                                open_folder(d);
                            }
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(can_zip, egui::Button::new("Export Diagnostics ZIP"))
                            .clicked()
                        {
                            self.export_zip();
                            ui.close_menu();
                        }
                        ui.separator();
                        ui.checkbox(&mut self.log_word_wrap, "Word Wrap");
                        ui.checkbox(&mut self.log_auto_scroll, "Auto Scroll");
                    },
                );
            }
        });

        if let Some((msg, is_err, when)) = &self.action_feedback {
            if when.elapsed() < Duration::from_secs(4) {
                ui.label(RichText::new(msg).size(FONT_SECONDARY).color(if *is_err {
                    ERROR_TEXT
                } else {
                    SUCCESS_TEXT
                }));
            } else {
                self.action_feedback = None;
            }
        }

        if self.total_log_lines > self.log_lines.len() {
            ui.label(
                RichText::new(format!(
                    "Showing latest {} of {} lines (Copy All / Save Logs export full disk log).",
                    self.log_lines.len(),
                    self.total_log_lines
                ))
                .size(11.0)
                .color(TEXT_MUTED),
            );
        }
    }

    fn render_log_viewer(&mut self, ui: &mut egui::Ui, id_salt: &str, max_height: f32) {
        let mut read_only_slice: &str = self.visible_log_text.as_str();
        let word_wrap = self.log_word_wrap;

        egui::Frame::new()
            .fill(BG_SURFACE_ALT)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(CONTROL_RADIUS))
            .inner_margin(Margin::same(6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let scroll = if word_wrap {
                    egui::ScrollArea::vertical()
                } else {
                    egui::ScrollArea::both()
                }
                .id_salt(id_salt)
                .max_height(max_height)
                .min_scrolled_height(max_height.min(180.0))
                .auto_shrink([false, false])
                .stick_to_bottom(self.log_auto_scroll);

                let out = scroll.show(ui, |ui| {
                    let mut layouter = |ui: &egui::Ui, text: &str, wrap_width: f32| {
                        let w = if word_wrap { wrap_width } else { f32::INFINITY };
                        semantic_log_layout(ui, text, w)
                    };

                    let edit = egui::TextEdit::multiline(&mut read_only_slice)
                        .frame(false)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(if word_wrap { f32::INFINITY } else { 2000.0 })
                        .desired_rows(10)
                        .layouter(&mut layouter);

                    ui.add(edit)
                });

                if self.log_auto_scroll && out.inner.hovered() {
                    let scrolled_up = ui.input(|i| i.raw_scroll_delta.y > 0.0);
                    if scrolled_up {
                        self.log_auto_scroll = false;
                    }
                }
            });
    }

    fn current_state_tone(&self, busy: bool) -> SemanticTone {
        if busy {
            SemanticTone::Processing
        } else if self.error_message.is_some() {
            SemanticTone::Failed
        } else if let Some(done) = &self.completion {
            overall_validation_badge(done).0
        } else {
            SemanticTone::NotTested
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
        if busy || self.probing || self.zip_rx.is_some() {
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
            .frame(
                egui::Frame::new()
                    .fill(BG_APP)
                    .inner_margin(Margin::same(SPACE_WINDOW)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("main_window_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let avail_w = ui.available_width();
                        ui.set_width(avail_w);
                        ui.spacing_mut().item_spacing = Vec2::new(SPACE_MD, SPACE_MD);

                        self.render_header(ui);

                        if !self.tools_ready() {
                            semantic_banner(
                                ui,
                                SemanticTone::Failed,
                                "FFmpeg and FFprobe are required",
                                Some("Place ffmpeg.exe and ffprobe.exe beside ts-rebuild.exe, in bin/, on PATH, or select them in Dependencies."),
                            );
                        }

                        if avail_w >= TWO_COLUMN_BREAKPOINT {
                            let col_gap = SPACE_LG;
                            let left_w = ((avail_w - col_gap) * 0.55).floor();
                            let right_w = (avail_w - col_gap - left_w).max(260.0);

                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = col_gap;

                                ui.allocate_ui_with_layout(
                                    Vec2::new(left_w, 0.0),
                                    Layout::top_down(Align::LEFT),
                                    |ui| {
                                        ui.set_width(left_w);
                                        ui.spacing_mut().item_spacing.y = SPACE_MD;
                                        self.render_source_output_card(ui, busy);
                                        self.render_settings_card(ui, busy);
                                        self.render_progress_actions_card(ui, busy);
                                    },
                                );

                                ui.allocate_ui_with_layout(
                                    Vec2::new(right_w, 0.0),
                                    Layout::top_down(Align::LEFT),
                                    |ui| {
                                        ui.set_width(right_w);
                                        ui.spacing_mut().item_spacing.y = SPACE_MD;
                                        self.render_validation_card(ui, busy);
                                        self.render_log_card(ui, ctx);
                                        self.render_dependencies_card(ui, busy);
                                    },
                                );
                            });
                        } else {
                            // Responsive single-column stacked layout for narrow windows
                            self.render_source_output_card(ui, busy);
                            self.render_settings_card(ui, busy);
                            self.render_progress_actions_card(ui, busy);
                            self.render_validation_card(ui, busy);
                            self.render_log_card(ui, ctx);
                            self.render_dependencies_card(ui, busy);
                        }
                    });
            });

        // Expandable Diagnostic Log Window
        let mut open_expanded = self.log_expanded;
        if open_expanded {
            egui::Window::new("Diagnostic Log Viewer")
                .open(&mut open_expanded)
                .resizable(true)
                .default_size([840.0, 560.0])
                .min_size([520.0, 340.0])
                .show(ctx, |ui| {
                    self.render_log_toolbar(ui, ctx, true);
                    ui.add_space(SPACE_XS);
                    let avail = (ui.available_height() - 12.0).max(220.0);
                    self.render_log_viewer(ui, "expanded_log_scroll_v2", avail);
                });
            self.log_expanded = open_expanded;
        }

        if hovering_file {
            paint_drop_overlay(ctx);
        }
    }
}

fn metric_item(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.label(RichText::new(label).size(11.0).color(TEXT_MUTED));
        ui.label(
            RichText::new(value)
                .size(FONT_SECONDARY)
                .strong()
                .color(TEXT_PRIMARY),
        );
    });
}

fn overall_validation_badge(done: &CompletionInfo) -> (SemanticTone, &'static str) {
    let v = &done.verification;
    let output_bad = v.output_container_integrity.starts_with("Malformed")
        || v.output_decoding_integrity.starts_with("Failed");
    if output_bad {
        return (SemanticTone::Failed, "Failed");
    }
    let source_bad = v
        .source_container_integrity
        .to_ascii_lowercase()
        .contains("malformed");
    if done.warning.is_some() {
        (SemanticTone::Warning, "Warning")
    } else if source_bad {
        (SemanticTone::Warning, "Source warning")
    } else {
        (SemanticTone::Passed, "Passed")
    }
}

fn render_validation_rows(ui: &mut egui::Ui, v: &VerificationResults) {
    ui.spacing_mut().item_spacing.y = 6.0;

    // 1. Source container integrity
    let (src_tone, src_badge) = if v
        .source_container_integrity
        .to_ascii_lowercase()
        .contains("malformed")
        || v.source_container_integrity
            .to_ascii_lowercase()
            .contains("warning")
    {
        (SemanticTone::Warning, "Warning")
    } else {
        (SemanticTone::Passed, "Passed")
    };
    validation_row(
        ui,
        "Source container integrity",
        src_tone,
        src_badge,
        &concise_summary(&v.source_container_integrity, 96),
        &v.source_container_integrity,
    );

    // 2. Source packet accessibility
    let (pkt_tone, pkt_badge) = if v.source_packet_accessibility.starts_with("Incomplete") {
        (SemanticTone::Warning, "Incomplete")
    } else if v
        .source_packet_accessibility
        .starts_with("Declared packet counts accessible")
    {
        (SemanticTone::Info, "Accessible")
    } else {
        (SemanticTone::NotTested, "Not tested")
    };
    validation_row(
        ui,
        "Source packet accessibility",
        pkt_tone,
        pkt_badge,
        &concise_summary(&v.source_packet_accessibility, 96),
        &v.source_packet_accessibility,
    );

    // 3. Output container integrity
    let (out_c_tone, out_c_badge) = if v.output_container_integrity.starts_with("Malformed") {
        (SemanticTone::Failed, "Failed")
    } else if v
        .output_container_integrity
        .to_ascii_lowercase()
        .contains("warning(")
    {
        (SemanticTone::Warning, "Warning")
    } else {
        (SemanticTone::Passed, "Passed")
    };
    validation_row(
        ui,
        "Output container integrity",
        out_c_tone,
        out_c_badge,
        &concise_summary(&v.output_container_integrity, 96),
        &v.output_container_integrity,
    );

    // 4. Output decoding integrity
    let (dec_tone, dec_badge) = if v.output_decoding_integrity.starts_with("Passed") {
        (SemanticTone::Passed, "Passed")
    } else if v.output_decoding_integrity.starts_with("Failed") {
        (SemanticTone::Failed, "Failed")
    } else {
        (SemanticTone::NotTested, "Not tested")
    };
    validation_row(
        ui,
        "Output decoding integrity",
        dec_tone,
        dec_badge,
        &concise_summary(&v.output_decoding_integrity, 96),
        &v.output_decoding_integrity,
    );

    // 5. Output timestamp alignment
    let (ts_tone, ts_badge) = if v.output_timestamp_alignment.starts_with("Discrepancy") {
        (SemanticTone::Warning, "Warning")
    } else if v.output_timestamp_alignment.starts_with("Unavailable") {
        (SemanticTone::NotTested, "Not tested")
    } else {
        (SemanticTone::Passed, "Passed")
    };
    validation_row(
        ui,
        "Output timestamp alignment",
        ts_tone,
        ts_badge,
        &concise_summary(&v.output_timestamp_alignment, 110),
        &v.output_timestamp_alignment,
    );
}

fn concise_summary(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let truncated: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{truncated}…")
    }
}

fn read_short_version(exe: &Path) -> Option<String> {
    let out = hidden_command(exe)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let first = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .to_owned();
    let ver = first
        .split_whitespace()
        .nth(2)
        .unwrap_or("Detected")
        .split('-')
        .next()
        .unwrap_or("Detected");
    Some(format!("v{ver}"))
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
