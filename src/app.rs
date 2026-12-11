use crate::media::diagnostics::{build_consolidated_diagnostics_report, export_diagnostics_zip};
use crate::media::pipeline::{
    detect_encoders, detect_tools, format_bytes, format_clock, hidden_command, probe_source,
    rebuild, CompletionInfo, Encoder, EncoderSupport, Job, ProgressUpdate, SourceInfo, ToolPaths,
    VerificationResults, WorkerEvent,
};
use crate::ui::components::{
    app_brand_logo, collapsible_card, compact_strip, compact_toolbar_button,
    compact_validation_row, file_name_field, form_label, metadata_chip, modern_checkbox,
    modern_slider, paint_drop_overlay, primary_button, secondary_button, section_card,
    segmented_encoder_button, semantic_log_layout, status_badge, thin_progress_bar, SemanticTone,
};
use crate::ui::theme::*;
use eframe::egui::{self, Align, CornerRadius, Layout, Margin, RichText, Stroke, Vec2};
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

const MAX_VISIBLE_LOG_LINES: usize = 400;
const MAX_CLIPBOARD_BYTES: usize = 8 * 1024 * 1024; // 8 MB safe clipboard cap
const TWO_COLUMN_BREAKPOINT: f32 = 840.0;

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

enum ProbeEvent {
    Result(PathBuf, Result<SourceInfo, String>),
}

pub struct App {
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
    brand_logo: Option<egui::TextureHandle>,
}

impl App {
    pub fn new(ctx: &egui::Context, icon_data: Option<&egui::IconData>) -> Self {
        let brand_logo = icon_data.map(|icon| {
            let color_image = egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            );
            ctx.load_texture(
                "frame_shift_brand_logo",
                color_image,
                egui::TextureOptions::LINEAR,
            )
        });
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
            brand_logo,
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

    // ── Fixed Compact Top Header (52–60px) ───────────────────────────────────
    fn render_top_header(&self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("top_header_panel")
            .frame(
                egui::Frame::new()
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .inner_margin(Margin::symmetric(16, 9)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    app_brand_logo(ui, self.brand_logo.as_ref());
                    ui.label(
                        RichText::new("TS Rebuild")
                            .font(font_medium(FONT_APP_TITLE))
                            .color(BRAND_DEEP_NAVY),
                    );
                    ui.label(RichText::new("|").size(15.0).color(BORDER));
                    ui.label(
                        RichText::new("Media conversion & recovery utility")
                            .size(FONT_BODY)
                            .color(TEXT_MUTED),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                                .size(FONT_HELPER)
                                .color(TEXT_MUTED),
                        );
                        if self.tools_ready() {
                            status_badge(ui, SemanticTone::Passed, "FFmpeg Ready");
                        } else {
                            status_badge(ui, SemanticTone::Failed, "FFmpeg Missing");
                        }
                    });
                });
            });
    }

    // ── Persistent Elevated Bottom Conversion Footer (Always Visible) ────────
    fn render_persistent_footer(&mut self, ctx: &egui::Context, busy: bool) {
        egui::TopBottomPanel::bottom("persistent_footer_panel")
            .frame(
                egui::Frame::new()
                    .fill(BG_SURFACE)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .shadow(SHADOW_FOOTER)
                    .inner_margin(Margin::symmetric(16, 12)),
            )
            .show(ctx, |ui| {
                let avail_w = ui.available_width();
                let actions_w = 376.0_f32.min(avail_w * 0.55);
                let left_w = (avail_w - actions_w - 16.0).max(200.0);

                ui.horizontal(|ui| {
                    // Left: status + thin progress bar + metrics
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, 0.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_width(left_w);
                            ui.spacing_mut().item_spacing.y = 5.0;

                            let frac = self.progress.as_ref().map(|p| p.fraction).unwrap_or(0.0);
                            let bar_col = if self.error_message.is_some() {
                                ERROR_TEXT
                            } else if !busy && self.completion.is_some() {
                                SUCCESS_BAR
                            } else {
                                PRIMARY
                            };

                            ui.horizontal(|ui| {
                                status_badge(ui, self.current_state_tone(busy), &self.status);
                                if self.progress.is_some() {
                                    let pct = format!("{:.0}%", frac * 100.0);
                                    ui.label(
                                        RichText::new(pct)
                                            .font(font_regular(FONT_METRIC))
                                            .color(TEXT_PRIMARY),
                                    );
                                    if let Some(p) = &self.progress {
                                        let exp = p
                                            .expected_secs
                                            .map(format_clock)
                                            .unwrap_or_else(|| "—".into());
                                        let eta = p
                                            .eta_secs
                                            .map(format_clock)
                                            .unwrap_or_else(|| "—".into());
                                        let size = if p.output_bytes > 0 {
                                            format_bytes(p.output_bytes)
                                        } else {
                                            "—".into()
                                        };
                                        let spd = if p.speed_text.is_empty() {
                                            "—"
                                        } else {
                                            p.speed_text.as_str()
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!(
                                                    "{} / {}  ·  {}  ·  Elapsed {}  ·  ETA {}  ·  {}",
                                                    format_clock(p.processed_secs),
                                                    exp,
                                                    spd,
                                                    format_clock(p.elapsed_secs),
                                                    eta,
                                                    size,
                                                ))
                                                .size(FONT_HELPER)
                                                .color(TEXT_SECONDARY),
                                            )
                                            .truncate(),
                                        );
                                    }
                                } else if self.input.is_some() {
                                    ui.label(
                                        RichText::new("Ready to rebuild selected recording")
                                            .size(FONT_HELPER)
                                            .color(TEXT_MUTED),
                                    );
                                } else {
                                    ui.label(
                                        RichText::new("Select or drop a recording to begin")
                                            .size(FONT_HELPER)
                                            .color(TEXT_MUTED),
                                    );
                                }
                            });

                            thin_progress_bar(ui, frac, bar_col);
                        },
                    );

                    // Right: persistent action controls (Rebuild MP4 always visible)
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;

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
                        if secondary_button(ui, "Open folder", can_open_folder, 104.0)
                            .on_hover_text("Open output folder in Explorer")
                            .clicked()
                        {
                            if let Some(out) = &self.output {
                                open_output_folder(out);
                            }
                        }
                    });
                });

                if let Some(err) = &self.error_message {
                    ui.add_space(6.0);
                    compact_strip(ui, SemanticTone::Failed, "Conversion failed", Some(err));
                }
            });
    }

    // ── Left Column Cards ────────────────────────────────────────────────────
    fn render_source_output_card(&mut self, ui: &mut egui::Ui, busy: bool) {
        section_card(
            ui,
            "Source & Output",
            |ui| {
                ui.label(
                    RichText::new(".ts · .mts · .m2ts · .mp4")
                        .size(FONT_HELPER)
                        .color(TEXT_MUTED),
                );
            },
            |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    if self.input.is_none() {
                        // Compact drop zone when no source is selected
                        egui::Frame::new()
                            .fill(BG_SURFACE_ALT)
                            .stroke(Stroke::new(1.0_f32, BORDER))
                            .corner_radius(CornerRadius::same(CONTROL_RADIUS))
                            .inner_margin(Margin::symmetric(14, 15))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 3.0;
                                        ui.label(
                                            RichText::new("Drop a recording here")
                                                .font(font_medium(FONT_BODY))
                                                .color(TEXT_PRIMARY),
                                        );
                                        ui.label(
                                            RichText::new(
                                                "Supports MPEG-TS, MTS, M2TS, and MP4 files",
                                            )
                                            .size(FONT_HELPER)
                                            .color(TEXT_MUTED),
                                        );
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if secondary_button(ui, "Browse…", !busy, 94.0).clicked()
                                        {
                                            if let Some(p) = rfd::FileDialog::new()
                                                .add_filter("Video", &["ts", "mts", "m2ts", "mp4"])
                                                .pick_file()
                                            {
                                                self.select_input(p);
                                            }
                                        }
                                    });
                                });
                            });
                        return;
                    }

                    let btn_w = 94.0;
                    let label_w = 58.0;

                    // Compact selected source row
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(label_w, CONTROL_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| form_label(ui, "Source", None),
                        );
                        let field_w = (ui.available_width() - btn_w - SPACE_SM - 18.0).max(100.0);
                        file_name_field(ui, self.input.as_deref(), "Select source…", field_w);
                        if secondary_button(ui, "Browse…", !busy, btn_w).clicked() {
                            if let Some(p) = rfd::FileDialog::new()
                                .add_filter("Video", &["ts", "mts", "m2ts", "mp4"])
                                .pick_file()
                            {
                                self.select_input(p);
                            }
                        }
                    });

                    // Single compact metadata row
                    if self.probing {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.add_space(label_w + SPACE_SM);
                            ui.label(
                                RichText::new("Inspecting source metadata…")
                                    .size(FONT_HELPER)
                                    .color(TEXT_MUTED),
                            );
                        });
                    } else if let Some(info) = &self.source_info {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.add_space(label_w + SPACE_SM);
                            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                            metadata_chip(ui, &format!("{}×{}", info.width, info.height), false);
                            metadata_chip(ui, &info.video_codec.to_uppercase(), true);
                            metadata_chip(ui, &format!("{:.3} fps", info.fps_hz), false);
                            metadata_chip(
                                ui,
                                &info
                                    .audio_codec
                                    .as_deref()
                                    .map(str::to_uppercase)
                                    .unwrap_or_else(|| "No audio".into()),
                                false,
                            );
                            if let Some(dur) = info.duration_secs {
                                metadata_chip(ui, &format_clock(dur / self.speed), false);
                            }
                            if let Some(sz) = info.file_size_bytes {
                                metadata_chip(ui, &format_bytes(sz), false);
                            }
                        });
                    } else if let Some(err) = &self.probe_error {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.add_space(label_w + SPACE_SM);
                            ui.label(RichText::new(err).size(FONT_HELPER).color(ERROR_TEXT));
                        });
                    }

                    ui.add_space(FORM_ROW_GAP);

                    // Compact output row
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(label_w, CONTROL_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| form_label(ui, "Output", None),
                        );
                        let field_w = (ui.available_width() - btn_w - SPACE_SM - 18.0).max(100.0);
                        file_name_field(ui, self.output.as_deref(), "Auto-suggested MP4", field_w);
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
            |ui| {
                ui.label(
                    RichText::new("H.264 · YUV420P · AAC 48 kHz · Faststart")
                        .size(FONT_HELPER)
                        .color(TEXT_MUTED),
                );
            },
            |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    let full_w = ui.available_width();
                    let label_w = 94.0;
                    let control_w = (full_w - label_w - SPACE_SM).max(180.0);

                    // Row 1: Encoder (two equal-width segmented buttons)
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(label_w, CONTROL_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                form_label(
                                    ui,
                                    "Encoder",
                                    Some("NVIDIA NVENC uses hardware acceleration when detected; CPU libx264 is the software fallback."),
                                );
                            },
                        );
                        let seg_w = ((control_w - 6.0) * 0.5).floor();
                        let nv_avail = self.encoder_support.nvenc;
                        let cpu_avail = self.encoder_support.libx264 || !nv_avail;
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if segmented_encoder_button(
                            ui,
                            seg_w,
                            self.encoder == Encoder::Nvidia,
                            !busy && nv_avail,
                            nv_avail,
                            "NVIDIA NVENC",
                        )
                        .on_hover_text(if nv_avail {
                            "NVIDIA H.264 NVENC detected (Preset P5, VBR CQ)"
                        } else {
                            "NVIDIA NVENC not detected in current FFmpeg/GPU environment"
                        })
                        .clicked()
                        {
                            self.encoder = Encoder::Nvidia;
                        }
                        if segmented_encoder_button(
                            ui,
                            seg_w,
                            self.encoder == Encoder::Cpu,
                            !busy && cpu_avail,
                            self.encoder_support.libx264,
                            "CPU libx264",
                        )
                        .on_hover_text("Software H.264 encoder (Preset Fast, CRF)")
                        .clicked()
                        {
                            self.encoder = Encoder::Cpu;
                        }
                    });

                    ui.add_space(FORM_ROW_GAP);

                    // Row 2: Quality (custom slider + compact editable numeric box)
                    ui.horizontal(|ui| {
                        let q_lbl = if self.encoder == Encoder::Nvidia {
                            "Quality (CQ)"
                        } else {
                            "Quality (CRF)"
                        };
                        ui.allocate_ui_with_layout(
                            Vec2::new(label_w, CONTROL_HEIGHT),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                form_label(
                                    ui,
                                    q_lbl,
                                    Some("Constant quality (14–28). Lower values yield higher visual quality and larger file sizes."),
                                );
                            },
                        );
                        let hint_txt = if self.encoder == Encoder::Nvidia {
                            "P5 · Lower = sharper"
                        } else {
                            "Fast · Lower = sharper"
                        };
                        let num_w = 48.0;
                        let hint_w = 132.0;
                        let slider_w = (control_w - num_w - hint_w - 18.0).max(95.0);

                        if modern_slider(ui, &mut self.quality, 14, 28, slider_w) {
                            self.quality_input = self.quality.to_string();
                        }

                        let edit_resp = ui.add_sized(
                            Vec2::new(num_w, CONTROL_HEIGHT - 4.0),
                            egui::TextEdit::singleline(&mut self.quality_input)
                                .font(font_regular(FONT_METRIC))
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

                        ui.label(RichText::new(hint_txt).size(FONT_HELPER).color(TEXT_MUTED));
                    });

                    ui.add_space(FORM_ROW_GAP);

                    // Row 3: Frame Rate & Playback Speed side-by-side equal-width dropdowns
                    let half_w = ((full_w - 12.0) * 0.5).floor();
                    let dd_w = (half_w - label_w - 6.0).max(105.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;

                        // Frame rate
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.allocate_ui_with_layout(
                                Vec2::new(label_w, CONTROL_HEIGHT),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    form_label(
                                        ui,
                                        "Frame rate",
                                        Some("Constant frame rate (CFR) output preserving original resolution."),
                                    );
                                },
                            );
                            let selected_fps = FPS_OPTIONS
                                .iter()
                                .find(|(v, _)| *v == self.fps)
                                .map(|(_, l)| *l)
                                .unwrap_or(&self.fps);
                            egui::ComboBox::from_id_salt("fps_combo_v3")
                                .width(dd_w)
                                .selected_text(selected_fps)
                                .show_ui(ui, |ui| {
                                    for (val, label) in FPS_OPTIONS {
                                        ui.selectable_value(&mut self.fps, val.to_owned(), label);
                                    }
                                });
                        });

                        // Playback speed
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.allocate_ui_with_layout(
                                Vec2::new(66.0, CONTROL_HEIGHT),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    form_label(
                                        ui,
                                        "Speed",
                                        Some("Scales video PTS and audio tempo together in a single re-encode pass."),
                                    );
                                },
                            );
                            let selected_spd = SPEED_OPTIONS
                                .iter()
                                .find(|(v, _)| (*v - self.speed).abs() < 0.001)
                                .map(|(_, l)| *l)
                                .unwrap_or("1.00×");
                            egui::ComboBox::from_id_salt("speed_combo_v3")
                                .width((dd_w + 16.0).min(160.0))
                                .selected_text(selected_spd)
                                .show_ui(ui, |ui| {
                                    for (val, label) in SPEED_OPTIONS {
                                        ui.selectable_value(&mut self.speed, val, label);
                                    }
                                });
                        });
                    });

                    ui.add_space(FORM_ROW_GAP);

                    // Row 4: Audio square checkboxes
                    ui.horizontal(|ui| {
                        ui.allocate_ui_with_layout(
                            Vec2::new(label_w, 26.0),
                            Layout::left_to_right(Align::Center),
                            |ui| form_label(ui, "Audio", None),
                        );
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 18.0;
                            modern_checkbox(
                                ui,
                                &mut self.audio_sync,
                                "Audio synchronization",
                                Some("Asynchronous audio resampling compensates for timestamp drift and gaps."),
                            );
                            modern_checkbox(
                                ui,
                                &mut self.preserve_pitch,
                                "Preserve pitch",
                                Some("Uses chained atempo filters to keep voice pitch natural above 1.00×."),
                            );
                        });
                    });
                });
            },
        );
    }

    fn render_advanced_diagnostics_card(&mut self, ui: &mut egui::Ui, busy: bool) {
        let active_count =
            usize::from(self.detailed_diagnostics) + usize::from(self.full_decode_verify);
        let badge = (active_count > 0).then(|| {
            (
                SemanticTone::Info,
                if active_count == 1 {
                    "1 enabled"
                } else {
                    "2 enabled"
                },
            )
        });
        let default_open = active_count > 0;

        collapsible_card(
            ui,
            "advanced_diagnostics_card",
            "Advanced Diagnostics",
            default_open,
            badge,
            |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 18.0;
                        modern_checkbox(
                            ui,
                            &mut self.detailed_diagnostics,
                            "Detailed Sync Diagnostics",
                            Some("Writes packet CSVs, JSON metadata, MP4/TS structure scans, and full FFmpeg info logs to logs/."),
                        );
                        modern_checkbox(
                            ui,
                            &mut self.full_decode_verify,
                            "Full Output Decode Verification",
                            Some("Decodes the entire generated MP4 to null after conversion to verify zero decoding errors."),
                        );
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Enabling deep diagnostics or full output decoding adds post-conversion analysis time.")
                            .size(FONT_HELPER)
                            .color(TEXT_MUTED),
                    );
                });
            },
        );
    }

    // ── Right Column Cards ───────────────────────────────────────────────────
    fn render_validation_card(&self, ui: &mut egui::Ui, busy: bool) {
        section_card(
            ui,
            "Validation Summary",
            |ui| {
                if busy {
                    status_badge(ui, SemanticTone::Processing, &self.status);
                } else if let Some(done) = &self.completion {
                    let (tone, lbl) = overall_validation_badge(done);
                    status_badge(ui, tone, lbl);
                } else {
                    status_badge(ui, SemanticTone::NotTested, "Idle");
                }
            },
            |ui| {
                if busy {
                    compact_strip(
                        ui,
                        SemanticTone::Processing,
                        &format!("{}…", self.status),
                        Some("Integrity checks will appear automatically after conversion."),
                    );
                    return;
                }

                let Some(done) = &self.completion else {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    for (id, title) in [
                        ("idle_v1", "Source integrity"),
                        ("idle_v2", "Packet accessibility"),
                        ("idle_v3", "Output container"),
                        ("idle_v4", "Decode integrity"),
                        ("idle_v5", "Timestamp alignment"),
                    ] {
                        compact_validation_row(
                            ui,
                            id,
                            title,
                            SemanticTone::NotTested,
                            "Not tested",
                            "Run a conversion to evaluate this check.",
                        );
                    }
                    return;
                };

                let v = &done.verification;
                let source_malformed = v
                    .source_container_integrity
                    .to_ascii_lowercase()
                    .contains("malformed");
                let output_clean = v.output_container_integrity.starts_with("Clean")
                    || v.output_container_integrity.starts_with("Valid");

                let output_name = done
                    .output
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("output.mp4");

                if source_malformed && output_clean && done.warning.is_none() {
                    compact_strip(
                        ui,
                        SemanticTone::Warning,
                        "Completed with source warning",
                        Some(&format!(
                            "{output_name} passed container validation; original recording has a malformed sample index."
                        )),
                    );
                    ui.add_space(6.0);
                } else if let Some(warn) = &done.warning {
                    compact_strip(
                        ui,
                        SemanticTone::Warning,
                        "Completed with warning",
                        Some(warn),
                    );
                    ui.add_space(6.0);
                } else {
                    compact_strip(
                        ui,
                        SemanticTone::Passed,
                        &format!("Output validated: {output_name}"),
                        None,
                    );
                    ui.add_space(6.0);
                }

                render_validation_rows(ui, v);

                if let Some(diag_dir) = &done.diagnostics_dir {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Logs: {}", diag_dir.display()))
                                    .size(FONT_HELPER)
                                    .color(TEXT_MUTED),
                            )
                            .truncate(),
                        )
                        .on_hover_text(diag_dir.display().to_string());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if compact_toolbar_button(ui, "Open folder", true).clicked() {
                                open_folder(diag_dir);
                            }
                        });
                    });
                }
            },
        );
    }

    fn render_log_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut action_copy_all = false;
        let mut action_copy_diag = false;
        let mut action_expand = false;
        let mut action_save = false;
        let mut action_open_dir = false;
        let mut action_zip = false;

        let has_logs = !self.visible_log_text.is_empty() || self.full_log_path.is_some();
        let diag_dir = self
            .completion
            .as_ref()
            .and_then(|c| c.diagnostics_dir.clone())
            .or_else(|| self.last_diag_dir.clone());
        let can_zip = self.zip_rx.is_none() && (diag_dir.is_some() || has_logs);
        let mut word_wrap = self.log_word_wrap;
        let mut auto_scroll = self.log_auto_scroll;

        section_card(
            ui,
            "Conversion Log",
            |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                // Overflow menu for secondary actions
                ui.menu_button(
                    RichText::new("More ▾")
                        .size(FONT_HELPER)
                        .color(TEXT_SECONDARY),
                    |ui| {
                        if ui
                            .add_enabled(has_logs, egui::Button::new("Save Logs…"))
                            .clicked()
                        {
                            action_save = true;
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(diag_dir.is_some(), egui::Button::new("Open Logs Folder"))
                            .clicked()
                        {
                            action_open_dir = true;
                            ui.close_menu();
                        }
                        if ui
                            .add_enabled(can_zip, egui::Button::new("Export Diagnostics ZIP…"))
                            .clicked()
                        {
                            action_zip = true;
                            ui.close_menu();
                        }
                        ui.separator();
                        modern_checkbox(ui, &mut word_wrap, "Word Wrap", None);
                        modern_checkbox(ui, &mut auto_scroll, "Auto Scroll", None);
                    },
                );
                if compact_toolbar_button(ui, "Expand", true)
                    .on_hover_text("Open full-size resizable diagnostic log viewer")
                    .clicked()
                {
                    action_expand = true;
                }
                if compact_toolbar_button(ui, "Copy Diagnostics", true)
                    .on_hover_text("Copy consolidated metadata, command, and validation report")
                    .clicked()
                {
                    action_copy_diag = true;
                }
                if compact_toolbar_button(ui, "Copy All", has_logs)
                    .on_hover_text("Copy complete raw conversion log from disk")
                    .clicked()
                {
                    action_copy_all = true;
                }
            },
            |ui| {
                if let Some((msg, is_err, when)) = &self.action_feedback {
                    if when.elapsed() < Duration::from_secs(4) {
                        ui.label(RichText::new(msg).size(FONT_HELPER).color(if *is_err {
                            ERROR_TEXT
                        } else {
                            SUCCESS_TEXT
                        }));
                        ui.add_space(4.0);
                    } else {
                        self.action_feedback = None;
                    }
                }

                if self.total_log_lines > self.log_lines.len() {
                    ui.label(
                        RichText::new(format!(
                            "Showing latest {} of {} lines (Copy All / Save Logs use full disk log).",
                            self.log_lines.len(),
                            self.total_log_lines
                        ))
                        .size(11.0)
                        .color(TEXT_MUTED),
                    );
                    ui.add_space(3.0);
                }

                self.render_log_viewer(ui, "inline_log_scroll_v3", 185.0);
            },
        );

        if word_wrap != self.log_word_wrap {
            self.log_word_wrap = word_wrap;
        }
        if auto_scroll != self.log_auto_scroll {
            self.log_auto_scroll = auto_scroll;
        }
        if action_copy_all {
            self.copy_all_logs(ctx);
        }
        if action_copy_diag {
            self.copy_diagnostics(ctx);
        }
        if action_expand {
            self.log_expanded = !self.log_expanded;
        }
        if action_save {
            self.save_logs_to_file();
        }
        if action_open_dir {
            if let Some(d) = &diag_dir {
                open_folder(d);
            }
        }
        if action_zip {
            self.export_zip();
        }
    }

    fn render_dependencies_card(&mut self, ui: &mut egui::Ui, busy: bool) {
        let ready = self.tools_ready();
        let badge = Some(if ready {
            (SemanticTone::Passed, "Ready")
        } else {
            (SemanticTone::Failed, "Missing")
        });

        collapsible_card(
            ui,
            "dependencies_card_v3",
            "Dependencies",
            !ready,
            badge,
            |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    self.render_dependency_row(ui, "FFmpeg", true, busy);
                    ui.add_space(6.0);
                    self.render_dependency_row(ui, "FFprobe", false, busy);
                });
            },
        );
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
                    .font(font_medium(FONT_LABEL))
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
            egui::Label::new(RichText::new(&path_text).size(FONT_HELPER).color(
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

    fn render_log_viewer(&mut self, ui: &mut egui::Ui, id_salt: &str, max_height: f32) {
        if self.visible_log_text.is_empty() {
            egui::Frame::new()
                .fill(BG_SURFACE_ALT)
                .stroke(Stroke::new(1.0_f32, BORDER))
                .corner_radius(CornerRadius::same(CONTROL_RADIUS))
                .inner_margin(Margin::symmetric(14, 26))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("No conversion logs yet")
                                .font(font_medium(FONT_LABEL))
                                .color(TEXT_SECONDARY),
                        );
                        ui.label(
                            RichText::new("FFmpeg output and validation details stream here during conversion.")
                                .size(FONT_HELPER)
                                .color(TEXT_MUTED),
                        );
                    });
                });
            return;
        }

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
                .min_scrolled_height(max_height.min(148.0))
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
                        .desired_rows(8)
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

        // 1. Fixed Top Header
        self.render_top_header(ctx);

        // 2. Fixed Persistent Bottom Conversion Footer (ALWAYS visible)
        self.render_persistent_footer(ctx, busy);

        // 3. Independently Scrollable Two-Column Center Content
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_APP)
                    .inner_margin(Margin::same(SPACE_WINDOW)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("main_window_scroll_v3")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let avail_w = ui.available_width();
                        ui.set_width(avail_w);
                        ui.spacing_mut().item_spacing = Vec2::new(SPACE_COL_GAP, SPACE_SECTION);

                        if !self.tools_ready() {
                            compact_strip(
                                ui,
                                SemanticTone::Failed,
                                "FFmpeg and FFprobe are required",
                                Some("Place ffmpeg.exe and ffprobe.exe beside ts-rebuild.exe, in bin/, on PATH, or select them in Dependencies."),
                            );
                        }

                        if avail_w >= TWO_COLUMN_BREAKPOINT {
                            let left_w = ((avail_w - SPACE_COL_GAP) * 0.55).floor();
                            let right_w = (avail_w - SPACE_COL_GAP - left_w).max(260.0);

                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = SPACE_COL_GAP;

                                ui.allocate_ui_with_layout(
                                    Vec2::new(left_w, 0.0),
                                    Layout::top_down(Align::LEFT),
                                    |ui| {
                                        ui.set_width(left_w);
                                        ui.spacing_mut().item_spacing.y = SPACE_SECTION;
                                        self.render_source_output_card(ui, busy);
                                        self.render_settings_card(ui, busy);
                                        self.render_advanced_diagnostics_card(ui, busy);
                                    },
                                );

                                ui.allocate_ui_with_layout(
                                    Vec2::new(right_w, 0.0),
                                    Layout::top_down(Align::LEFT),
                                    |ui| {
                                        ui.set_width(right_w);
                                        ui.spacing_mut().item_spacing.y = SPACE_SECTION;
                                        self.render_validation_card(ui, busy);
                                        self.render_log_card(ui, ctx);
                                        self.render_dependencies_card(ui, busy);
                                    },
                                );
                            });
                        } else {
                            self.render_source_output_card(ui, busy);
                            self.render_settings_card(ui, busy);
                            self.render_advanced_diagnostics_card(ui, busy);
                            self.render_validation_card(ui, busy);
                            self.render_log_card(ui, ctx);
                            self.render_dependencies_card(ui, busy);
                        }
                    });
            });

        // Elevated Resizable Expanded Log Window
        let mut open_expanded = self.log_expanded;
        if open_expanded {
            egui::Window::new("Diagnostic Log Viewer")
                .open(&mut open_expanded)
                .resizable(true)
                .default_size([860.0, 560.0])
                .min_size([520.0, 340.0])
                .show(ctx, |ui| {
                    let has_logs =
                        !self.visible_log_text.is_empty() || self.full_log_path.is_some();
                    let diag_dir = self
                        .completion
                        .as_ref()
                        .and_then(|c| c.diagnostics_dir.clone())
                        .or_else(|| self.last_diag_dir.clone());
                    let can_zip = self.zip_rx.is_none() && (diag_dir.is_some() || has_logs);

                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        if compact_toolbar_button(ui, "Copy All", has_logs).clicked() {
                            self.copy_all_logs(ctx);
                        }
                        if compact_toolbar_button(ui, "Copy Diagnostics", true).clicked() {
                            self.copy_diagnostics(ctx);
                        }
                        if compact_toolbar_button(ui, "Save Logs", has_logs).clicked() {
                            self.save_logs_to_file();
                        }
                        if compact_toolbar_button(ui, "Open Logs Folder", diag_dir.is_some())
                            .clicked()
                        {
                            if let Some(d) = &diag_dir {
                                open_folder(d);
                            }
                        }
                        if compact_toolbar_button(ui, "Export ZIP", can_zip).clicked() {
                            self.export_zip();
                        }
                        modern_checkbox(ui, &mut self.log_word_wrap, "Word Wrap", None);
                        modern_checkbox(ui, &mut self.log_auto_scroll, "Auto Scroll", None);
                    });
                    ui.add_space(6.0);
                    let avail = (ui.available_height() - 8.0).max(240.0);
                    self.render_log_viewer(ui, "expanded_log_scroll_v3", avail);
                });
            self.log_expanded = open_expanded;
        }

        if hovering_file {
            paint_drop_overlay(ctx);
        }
    }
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
    ui.spacing_mut().item_spacing.y = 5.0;

    // 1. Source integrity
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
    compact_validation_row(
        ui,
        "val_src_int",
        "Source integrity",
        src_tone,
        src_badge,
        &v.source_container_integrity,
    );

    // 2. Packet accessibility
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
    compact_validation_row(
        ui,
        "val_pkt_acc",
        "Packet accessibility",
        pkt_tone,
        pkt_badge,
        &v.source_packet_accessibility,
    );

    // 3. Output container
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
    compact_validation_row(
        ui,
        "val_out_con",
        "Output container",
        out_c_tone,
        out_c_badge,
        &v.output_container_integrity,
    );

    // 4. Decode integrity
    let (dec_tone, dec_badge) = if v.output_decoding_integrity.starts_with("Passed") {
        (SemanticTone::Passed, "Passed")
    } else if v.output_decoding_integrity.starts_with("Failed") {
        (SemanticTone::Failed, "Failed")
    } else {
        (SemanticTone::NotTested, "Not tested")
    };
    compact_validation_row(
        ui,
        "val_dec_int",
        "Decode integrity",
        dec_tone,
        dec_badge,
        &v.output_decoding_integrity,
    );

    // 5. Timestamp alignment
    let (ts_tone, ts_badge) = if v.output_timestamp_alignment.starts_with("Discrepancy") {
        (SemanticTone::Warning, "Warning")
    } else if v.output_timestamp_alignment.starts_with("Unavailable") {
        (SemanticTone::NotTested, "Not tested")
    } else {
        (SemanticTone::Passed, "Passed")
    };
    compact_validation_row(
        ui,
        "val_ts_aln",
        "Timestamp alignment",
        ts_tone,
        ts_badge,
        &v.output_timestamp_alignment,
    );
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
