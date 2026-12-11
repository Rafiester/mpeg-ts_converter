use crate::diagnostics::{
    analyze_media, build_timestamp_analysis_json, capture_versions, create_diagnostic_dir,
    format_command_file, format_summary, format_sync_report, probe_decoded_audio_samples,
    probe_packets, scan_mp4_sample_tables, write_packets_csv, MediaAnalysis,
};
use serde_json::Value;
use std::{
    collections::VecDeque,
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoder {
    Nvidia,
    Cpu,
}

impl Encoder {
    pub fn label(self) -> &'static str {
        match self {
            Encoder::Nvidia => "NVIDIA H.264 NVENC",
            Encoder::Cpu => "CPU libx264",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ToolPaths {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct EncoderSupport {
    pub nvenc: bool,
    pub libx264: bool,
}

#[derive(Clone, Debug)]
pub struct SourceInfo {
    pub width: u32,
    pub height: u32,
    pub fps_raw: String,
    pub fps_hz: f64,
    pub video_codec: String,
    pub audio_codec: Option<String>,
    pub duration_secs: Option<f64>,
    pub file_size_bytes: Option<u64>,
}

impl SourceInfo {
    pub fn summary(&self, speed: f64) -> String {
        let dur = self
            .duration_secs
            .map(|d| format_clock(d / speed))
            .unwrap_or_else(|| "Unknown duration".to_owned());
        let audio = match &self.audio_codec {
            Some(c) => format!("Audio: {}", c.to_uppercase()),
            None => "Video only".to_owned(),
        };
        let size = self
            .file_size_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "Unknown size".to_owned());
        format!(
            "{}×{} · {} ({:.3} fps) · {} · {} · {} · {}",
            self.width,
            self.height,
            self.video_codec.to_uppercase(),
            self.fps_hz,
            self.fps_raw,
            audio,
            dur,
            size
        )
    }
}

#[derive(Clone, Debug)]
pub struct ProgressUpdate {
    pub fraction: f32,
    pub processed_secs: f64,
    pub expected_secs: Option<f64>,
    pub speed_text: String,
    pub elapsed_secs: f64,
    pub eta_secs: Option<f64>,
    pub output_bytes: u64,
    pub status_text: String,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub input: PathBuf,
    pub output: PathBuf,
    pub encoder: Encoder,
    pub fps: String,
    pub quality: u32,
    pub speed: f64,
    pub audio_sync: bool,
    pub preserve_pitch: bool,
    pub detailed_diagnostics: bool,
    pub full_decode_verify: bool,
    pub ffmpeg_path: PathBuf,
    pub ffprobe_path: PathBuf,
}

#[derive(Clone, Debug)]
pub struct DecodeCheckReport {
    pub exit_code: Option<i32>,
    pub success: bool,
    pub has_wrong_sample_count: bool,
    pub error_lines: Vec<String>,
    pub decoded_video_frames: Option<u64>,
    pub declared_video_frames: Option<u64>,
    pub decoded_audio_frames: Option<u64>,
    pub decoded_pcm_samples: Option<u64>,
    pub audio_sample_rate: Option<u64>,
    pub raw_stderr: String,
}

#[derive(Clone, Debug)]
pub struct VerificationResults {
    pub source_container_integrity: String,
    pub source_packet_accessibility: String,
    pub output_container_integrity: String,
    pub output_decoding_integrity: String,
    pub output_timestamp_alignment: String,
    pub decode_report: Option<DecodeCheckReport>,
}

pub enum WorkerEvent {
    Info(String),
    LogFile(PathBuf),
    CommandInfo {
        command: String,
        version: String,
        filter_graph: String,
        input_format: String,
        raw_src_v_dur: Option<String>,
        raw_src_a_dur: Option<String>,
        parsed_src_v_dur: Option<f64>,
        parsed_src_a_dur: Option<f64>,
        demuxer_mitigation: Option<String>,
    },
    Progress(ProgressUpdate),
    Done(Result<CompletionInfo, String>),
}

#[derive(Clone, Debug)]
pub struct CompletionInfo {
    pub output: PathBuf,
    pub summary: String,
    pub warning: Option<String>,
    pub diagnostics_dir: Option<PathBuf>,
    pub full_log_path: PathBuf,
    pub ffmpeg_command: String,
    pub ffmpeg_version: String,
    pub filter_graph: String,
    pub input_format: String,
    pub raw_src_v_dur: Option<String>,
    pub raw_src_a_dur: Option<String>,
    pub parsed_src_v_dur: Option<f64>,
    pub parsed_src_a_dur: Option<f64>,
    pub raw_out_v_dur: Option<String>,
    pub raw_out_a_dur: Option<String>,
    pub parsed_out_v_dur: Option<f64>,
    pub parsed_out_a_dur: Option<f64>,
    pub demuxer_mitigation: Option<String>,
    pub verification: VerificationResults,
}

pub fn binary_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_owned()
    }
}

/// Detect an executable from:
/// 1. Manual override (if provided and is_file)
/// 2. Application executable directory
/// 3. Local `bin` directory (next to exe or in cwd)
/// 4. System PATH
pub fn resolve_binary(base: &str, manual: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = manual {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }

    let file = binary_name(base);
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join(&file), dir.join("bin").join(&file)] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    if let Ok(cwd) = env::current_dir() {
        let local_bin = cwd.join("bin").join(&file);
        if local_bin.is_file() {
            return Some(local_bin);
        }
    }

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(&file);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

pub fn detect_tools(manual_ffmpeg: Option<&Path>, manual_ffprobe: Option<&Path>) -> ToolPaths {
    ToolPaths {
        ffmpeg: resolve_binary("ffmpeg", manual_ffmpeg),
        ffprobe: resolve_binary("ffprobe", manual_ffprobe),
    }
}

pub fn hidden_command(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd
}

pub fn detect_encoders(ffmpeg_exe: &Path) -> EncoderSupport {
    let output = hidden_command(ffmpeg_exe)
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output();

    match output {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            EncoderSupport {
                nvenc: text.contains("h264_nvenc"),
                libx264: text.contains("libx264"),
            }
        }
        _ => EncoderSupport {
            nvenc: false,
            libx264: false,
        },
    }
}

/// Probe media file with FFprobe, capturing stdout JSON separately from stderr warnings.
/// Probe media file with FFprobe, capturing stdout JSON strictly separated from stderr.
pub fn probe_raw_with_stderr(
    ffprobe_exe: &Path,
    path: &Path,
    extra_input_args: &[&str],
    cancel: &AtomicBool,
) -> Result<(Value, String), String> {
    let mut cmd = hidden_command(ffprobe_exe);
    cmd.args([
        "-v",
        "warning",
        "-probesize",
        "100M",
        "-analyzeduration",
        "100M",
    ]);
    cmd.args(extra_input_args);
    let mut child = cmd
        .args(["-show_format", "-show_streams", "-of", "json"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFprobe unavailable: {e}"))?;

    let mut stdout = child.stdout.take().ok_or("Missing FFprobe stdout")?;
    let mut stderr = child.stderr.take().ok_or("Missing FFprobe stderr")?;

    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        stdout.read_to_end(&mut buf).map(|_| buf)
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        stderr.read_to_end(&mut buf).map(|_| buf)
    });

    let status = wait_cancel(&mut child, cancel);
    let out = out_handle
        .join()
        .map_err(|_| "FFprobe stdout reader failed".to_owned())?
        .map_err(|e| e.to_string())?;
    let err = err_handle
        .join()
        .map_err(|_| "FFprobe stderr reader failed".to_owned())?
        .map_err(|e| e.to_string())?;

    let stderr_text = String::from_utf8_lossy(&err).into_owned();
    if !status?.success() {
        let msg = stderr_text.trim();
        return Err(if msg.is_empty() {
            "FFprobe failed with non-zero exit status".to_owned()
        } else {
            format!("FFprobe failed: {msg}")
        });
    }

    let json = serde_json::from_slice(&out)
        .map_err(|e| format!("Invalid FFprobe JSON: {e}. {stderr_text}"))?;
    Ok((json, stderr_text))
}

pub fn probe_raw(ffprobe_exe: &Path, path: &Path, cancel: &AtomicBool) -> Result<Value, String> {
    probe_raw_with_stderr(ffprobe_exe, path, &[], cancel).map(|(v, _)| v)
}

pub fn probe_source(ffprobe_exe: &Path, path: &Path) -> Result<SourceInfo, String> {
    let cancel = AtomicBool::new(false);
    let meta = probe_raw(ffprobe_exe, path, &cancel)?;
    let streams = meta["streams"]
        .as_array()
        .ok_or("FFprobe returned no streams")?;
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video")
        .ok_or("No video stream found in file")?;
    let audio = streams.iter().find(|s| s["codec_type"] == "audio");

    let width = video["width"].as_u64().unwrap_or(0) as u32;
    let height = video["height"].as_u64().unwrap_or(0) as u32;
    if width == 0 || height == 0 {
        return Err("Could not determine video resolution".to_owned());
    }

    let fps_raw = ["r_frame_rate", "avg_frame_rate"]
        .iter()
        .filter_map(|k| video[*k].as_str())
        .find(|s| parse_fps(s).is_some())
        .unwrap_or("30")
        .to_owned();
    let fps_hz = parse_fps(&fps_raw).unwrap_or(30.0);

    let video_codec = video["codec_name"].as_str().unwrap_or("unknown").to_owned();
    let audio_codec = audio
        .and_then(|a| a["codec_name"].as_str())
        .map(str::to_owned);

    let duration_secs =
        parse_duration(&meta["format"]["duration"]).or_else(|| parse_duration(&video["duration"]));

    let file_size_bytes = fs::metadata(path).ok().map(|m| m.len());

    Ok(SourceInfo {
        width,
        height,
        fps_raw,
        fps_hz,
        video_codec,
        audio_codec,
        duration_secs,
        file_size_bytes,
    })
}

pub(crate) fn wait_cancel(child: &mut Child, cancel: &AtomicBool) -> Result<ExitStatus, String> {
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Conversion cancelled".into());
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    }
}

pub fn parse_fps(s: &str) -> Option<f64> {
    let val = if let Some((a, b)) = s.split_once('/') {
        let num = a.trim().parse::<f64>().ok()?;
        let den = b.trim().parse::<f64>().ok()?;
        if den == 0.0 {
            return None;
        }
        num / den
    } else {
        s.trim().parse::<f64>().ok()?
    };
    (val.is_finite() && (1.0..=240.0).contains(&val)).then_some(val)
}

fn parse_duration(val: &Value) -> Option<f64> {
    val.as_str()?
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite() && *x > 0.0)
}

pub fn format_clock(secs: f64) -> String {
    let n = secs.max(0.0).round() as u64;
    format!("{:02}:{:02}:{:02}", n / 3600, (n / 60) % 60, n % 60)
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn build_atempo_chain(mut speed: f64) -> String {
    let mut parts = Vec::new();
    while speed > 2.0 {
        parts.push("atempo=2.0".to_owned());
        speed /= 2.0;
    }
    if (speed - 1.0).abs() > 0.00001 {
        parts.push(format!("atempo={speed:.6}"));
    }
    parts.join(",")
}

/// Build the audio filter chain without independently resetting audio PTS away from video.
///
/// FFmpeg shifts all input streams jointly by `-format.start_time`. Using `first_pts=0`
/// anchors audio to that shared `0.000s` origin (padding initial silence if audio starts
/// later than video), matching video's `fps=<rate>:start_time=0`.
///
/// When `audio_sync` is enabled, `min_comp=0.020` (matching HandBrake's 20 ms audio
/// jitter floor) avoids micro-resampling on normal MPEG-TS PTS jitter while
/// `min_hard_comp=0.100` cleanly silence-pads/trims genuine missing intervals >= 100 ms.
fn build_audio_filter(speed: f64, audio_sync: bool, preserve_pitch: bool) -> String {
    let mut filters = Vec::new();
    if audio_sync {
        filters.push(
            "aresample=48000:async=1000:min_comp=0.020:min_hard_comp=0.100:first_pts=0".to_owned(),
        );
    } else {
        filters.push("aresample=48000:first_pts=0".to_owned());
    }

    if (speed - 1.0).abs() > 0.00001 {
        if preserve_pitch {
            let chain = build_atempo_chain(speed);
            if !chain.is_empty() {
                filters.push(chain);
            }
        } else {
            let scaled_rate = (48000.0 * speed).round() as u32;
            filters.push(format!("asetrate={scaled_rate},aresample=48000"));
        }
    }

    filters.join(",")
}

#[derive(Clone, Debug)]
struct PacketCountSummary {
    v_declared: Option<u64>,
    v_read: Option<u64>,
    v_dur: Option<f64>,
    a_declared: Option<u64>,
    a_read: Option<u64>,
    a_dur: Option<f64>,
}

fn probe_packet_counts(
    ffprobe_exe: &Path,
    path: &Path,
    extra_input_args: &[&str],
    cancel: &AtomicBool,
) -> Result<PacketCountSummary, String> {
    let mut cmd = hidden_command(ffprobe_exe);
    cmd.args([
        "-v",
        "error",
        "-probesize",
        "100M",
        "-analyzeduration",
        "100M",
    ]);
    cmd.args(extra_input_args);
    let mut child = cmd
        .args([
            "-count_packets",
            "-show_entries",
            "stream=codec_type,duration,nb_frames,nb_read_packets",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFprobe packet count probe failed: {e}"))?;

    let mut stdout = child.stdout.take().ok_or("Missing FFprobe stdout")?;
    let mut stderr = child.stderr.take().ok_or("Missing FFprobe stderr")?;
    let out_h = thread::spawn(move || {
        let mut b = Vec::new();
        stdout.read_to_end(&mut b).map(|_| b)
    });
    let err_h = thread::spawn(move || {
        let mut b = Vec::new();
        stderr.read_to_end(&mut b).map(|_| b)
    });

    let status = wait_cancel(&mut child, cancel);
    let out = out_h
        .join()
        .map_err(|_| "FFprobe stdout reader failed".to_owned())?
        .map_err(|e| e.to_string())?;
    let _ = err_h.join();
    if !status?.success() {
        return Err("FFprobe packet count probe exited with error".into());
    }

    let val: Value =
        serde_json::from_slice(&out).map_err(|e| format!("Invalid packet count JSON: {e}"))?;
    let empty = Vec::new();
    let streams = val["streams"].as_array().unwrap_or(&empty);
    let v = streams.iter().find(|s| s["codec_type"] == "video");
    let a = streams.iter().find(|s| s["codec_type"] == "audio");

    let parse_u64 = |opt: Option<&Value>, key: &str| {
        opt.and_then(|s| s[key].as_str())
            .and_then(|s| s.parse::<u64>().ok())
    };

    Ok(PacketCountSummary {
        v_declared: parse_u64(v, "nb_frames"),
        v_read: parse_u64(v, "nb_read_packets"),
        v_dur: v.and_then(|s| parse_duration(&s["duration"])),
        a_declared: parse_u64(a, "nb_frames"),
        a_read: parse_u64(a, "nb_read_packets"),
        a_dur: a.and_then(|s| parse_duration(&s["duration"])),
    })
}

fn build_ffmpeg_args(
    job: &Job,
    has_audio: bool,
    target_fps: &str,
    target_hz: f64,
    demuxer_extra_args: &[&str],
    temp_out: &Path,
) -> Vec<String> {
    let loglevel = if job.detailed_diagnostics {
        "info"
    } else {
        "warning"
    };

    let mut args: Vec<String> = vec![
        "-hide_banner",
        "-nostdin",
        "-n",
        "-loglevel",
        loglevel,
        "-nostats",
        "-stats_period",
        "0.5",
        "-progress",
        "pipe:1",
        "-fflags",
        "+genpts",
        "-probesize",
        "100M",
        "-analyzeduration",
        "100M",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for a in demuxer_extra_args {
        args.push((*a).to_owned());
    }
    args.push("-i".into());
    args.push(job.input.display().to_string());

    args.extend(["-map".into(), "0:v:0".into()]);
    if has_audio {
        args.extend(["-map".into(), "0:a:0".into()]);
    }

    let vf = if (job.speed - 1.0).abs() <= 0.00001 {
        format!("fps={target_fps}:start_time=0")
    } else {
        format!("setpts=PTS/{},fps={target_fps}:start_time=0", job.speed)
    };
    args.extend(["-vf".into(), vf]);

    if has_audio {
        let af = build_audio_filter(job.speed, job.audio_sync, job.preserve_pitch);
        args.extend([
            "-af".into(),
            af,
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "192k".into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
        ]);
    }

    let q = job.quality.to_string();
    match job.encoder {
        Encoder::Nvidia => {
            args.extend([
                "-c:v".into(),
                "h264_nvenc".into(),
                "-preset".into(),
                "p5".into(),
                "-rc".into(),
                "vbr".into(),
                "-cq".into(),
                q,
                "-b:v".into(),
                "0".into(),
            ]);
        }
        Encoder::Cpu => {
            args.extend([
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "fast".into(),
                "-crf".into(),
                q,
            ]);
        }
    }

    // `fps=<rate>:start_time=0` is the single source of truth for CFR timing;
    // `-fps_mode passthrough` avoids redundant muxer-level CFR frame dropping/duplication.
    let gop = target_hz.round().max(1.0).to_string();
    args.extend([
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-profile:v".into(),
        "high".into(),
        "-fps_mode".into(),
        "passthrough".into(),
        "-g".into(),
        gop,
        "-video_track_timescale".into(),
        "120000".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-f".into(),
        "mp4".into(),
        temp_out.display().to_string(),
    ]);

    args
}

pub fn rebuild(
    job: &Job,
    tx: &Sender<WorkerEvent>,
    cancel: &AtomicBool,
) -> Result<CompletionInfo, String> {
    if !job.input.is_file() {
        return Err("Source file not found".into());
    }
    if job.input == job.output {
        return Err(
            "Output path cannot match the source file (source files are never overwritten).".into(),
        );
    }
    if job.output.exists() {
        return Err("Output file already exists. Choose a different filename.".into());
    }
    let parent = job.output.parent().ok_or("Invalid output path")?;
    if !parent.is_dir() {
        return Err("Output folder does not exist".into());
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();

    let versions = capture_versions(&job.ffmpeg_path, &job.ffprobe_path);
    let diag_dir = if job.detailed_diagnostics {
        let dir = create_diagnostic_dir()?;
        let _ = tx.send(WorkerEvent::Info(format!(
            "Detailed Sync Diagnostics enabled → {}",
            dir.display()
        )));
        let _ = fs::write(dir.join("ffmpeg_version.txt"), &versions);
        Some(dir)
    } else {
        None
    };

    let full_log_path = diag_dir
        .as_ref()
        .map(|d| d.join("ffmpeg_stderr.log"))
        .unwrap_or_else(|| {
            env::temp_dir().join(format!(
                "ts-rebuild-stderr-{}-{stamp}.log",
                std::process::id()
            ))
        });
    let _ = tx.send(WorkerEvent::LogFile(full_log_path.clone()));

    let _ = tx.send(WorkerEvent::Info(
        "Probing source file with FFprobe…".into(),
    ));
    let (meta_initial, probe_stderr) =
        probe_raw_with_stderr(&job.ffprobe_path, &job.input, &[], cancel)?;

    let input_format = meta_initial["format"]["format_name"]
        .as_str()
        .unwrap_or("unknown")
        .to_owned();
    let is_mov_mp4 = input_format.contains("mp4") || input_format.contains("mov");
    let has_wrong_sample_count = probe_stderr
        .to_ascii_lowercase()
        .contains("wrong sample count");

    let mut use_adv_editlist_zero = false;
    let mut recovery_incomplete = false;
    let mut demuxer_mitigation: Option<String> = None;
    let mut source_packet_accessibility =
        "Not individually packet-counted (no sample-index error detected)".to_owned();

    let source_container_integrity = if has_wrong_sample_count {
        let table_detail = if is_mov_mp4 {
            let tables = scan_mp4_sample_tables(&job.input);
            let mismatches: Vec<String> = tables
                .iter()
                .filter_map(|t| {
                    let sc = t.stsc_computed_samples?;
                    let sz = t.stsz_sample_count? as u64;
                    (sc != sz).then(|| {
                        format!(
                            "Track {}: stsc_sum={} != stsz={} (stts={:?}, ctts={:?})",
                            t.track_index, sc, sz, t.stts_total_samples, t.ctts_total_samples
                        )
                    })
                })
                .collect();
            if mismatches.is_empty() {
                String::new()
            } else {
                format!(" [{}]", mismatches.join("; "))
            }
        } else {
            String::new()
        };
        format!(
            "Malformed source sample index ('wrong sample count'{table_detail}; source-only — direct rebuild retained)"
        )
    } else if !probe_stderr.trim().is_empty() {
        format!(
            "Demuxer warnings reported ({} line(s))",
            probe_stderr.lines().count()
        )
    } else {
        format!("Clean ({input_format}, 0 demuxer warnings)")
    };

    let meta = if is_mov_mp4 && has_wrong_sample_count {
        let _ = tx.send(WorkerEvent::Info(
            "Malformed sample index detected ('wrong sample count' in MOV/MP4 demuxer). Measuring packet counts before/after edit-list workaround…".into(),
        ));
        let before = probe_packet_counts(&job.ffprobe_path, &job.input, &[], cancel).ok();
        let after = probe_packet_counts(
            &job.ffprobe_path,
            &job.input,
            &["-advanced_editlist", "0"],
            cancel,
        )
        .ok();

        let mut notes = vec![
            "Malformed sample index detected (FFmpeg MOV/MP4 demuxer reported 'wrong sample count'; source file on disk is never modified so FFmpeg will still log this warning during conversion).".to_owned(),
        ];

        if let Some(b) = &before {
            notes.push(format!(
                "Default demuxing measured: video {}/{} pkts (hdr {:?}s), audio {}/{} pkts (hdr {:?}s).",
                b.v_read.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                b.v_declared.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                b.v_dur.map(|d| format!("{d:.3}")).unwrap_or_else(|| "?".into()),
                b.a_read.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                b.a_declared.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                b.a_dur.map(|d| format!("{d:.3}")).unwrap_or_else(|| "?".into()),
            ));
        }

        if let (Some(b), Some(a)) = (&before, &after) {
            let a_gained = a.a_read.unwrap_or(0).saturating_sub(b.a_read.unwrap_or(0));
            let v_gained = a.v_read.unwrap_or(0).saturating_sub(b.v_read.unwrap_or(0));
            if a_gained > 0 || v_gained > 0 {
                use_adv_editlist_zero = true;
                notes.push(format!(
                    "Edit-list workaround applied (-advanced_editlist 0): video {}/{} pkts (+{}), audio {}/{} pkts (+{}), hdr dur V={}s A={}s.",
                    a.v_read.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                    a.v_declared.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                    v_gained,
                    a.a_read.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                    a.a_declared.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                    a_gained,
                    a.v_dur.map(|d| format!("{d:.3}")).unwrap_or_else(|| "?".into()),
                    a.a_dur.map(|d| format!("{d:.3}")).unwrap_or_else(|| "?".into()),
                ));
            } else {
                notes.push(
                    "Edit-list workaround (-advanced_editlist 0) did not recover additional packets; keeping default demuxing.".to_owned(),
                );
            }

            let active = if use_adv_editlist_zero { a } else { b };
            let v_ok = active
                .v_declared
                .is_none_or(|d| active.v_read.unwrap_or(0) >= d);
            let a_ok = active
                .a_declared
                .is_none_or(|d| active.a_read.unwrap_or(0) >= d);
            let mode_label = if use_adv_editlist_zero {
                "-advanced_editlist 0"
            } else {
                "default demuxer"
            };
            if v_ok && a_ok {
                source_packet_accessibility = format!(
                    "Declared packet counts accessible via {mode_label} (V: {}/{}, A: {}/{}; matching declared counts does not guarantee lossless source recovery)",
                    active.v_read.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                    active.v_declared.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                    active.a_read.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                    active.a_declared.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                );
                notes.push(format!("{source_packet_accessibility}."));
            } else {
                recovery_incomplete = true;
                source_packet_accessibility = format!(
                    "Incomplete via {mode_label} (V: {}/{}, A: {}/{}; some declared samples inaccessible)",
                    active.v_read.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                    active.v_declared.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                    active.a_read.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                    active.a_declared.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                );
                notes.push(
                    "Source recovery incomplete: some declared samples remain inaccessible to FFmpeg's MOV demuxer (container-level repair may be required).".to_owned(),
                );
            }
        }

        let combined = notes.join(" ");
        let _ = tx.send(WorkerEvent::Info(combined.clone()));
        demuxer_mitigation = Some(combined);

        if use_adv_editlist_zero {
            let (meta_c, _) = probe_raw_with_stderr(
                &job.ffprobe_path,
                &job.input,
                &["-advanced_editlist", "0"],
                cancel,
            )?;
            meta_c
        } else {
            meta_initial
        }
    } else {
        meta_initial
    };

    let streams = meta["streams"]
        .as_array()
        .ok_or("FFprobe returned no streams")?;
    let video = streams
        .iter()
        .find(|s| s["codec_type"] == "video")
        .ok_or("No video stream found")?;
    let audio_stream = streams.iter().find(|s| s["codec_type"] == "audio");
    let has_audio = audio_stream.is_some();

    let src_width = video["width"].as_u64().unwrap_or(0);
    let src_height = video["height"].as_u64().unwrap_or(0);
    let raw_src_v_dur = video["duration"].as_str().map(str::to_owned);
    let raw_src_a_dur = audio_stream.and_then(|a| a["duration"].as_str().map(str::to_owned));
    let src_v_dur = parse_duration(&video["duration"]);
    let src_a_dur = audio_stream.and_then(|a| parse_duration(&a["duration"]));

    let demuxer_extra_args: &[&str] = if use_adv_editlist_zero {
        &["-advanced_editlist", "0"]
    } else {
        &[]
    };

    let input_analysis: Option<MediaAnalysis> = if let Some(dir) = &diag_dir {
        if let Ok(pretty) = serde_json::to_string_pretty(&meta) {
            let _ = fs::write(dir.join("input_metadata.json"), pretty);
        }
        let _ = tx.send(WorkerEvent::Info(
            "Diagnostics: scanning source packets and decoded audio samples with FFprobe…".into(),
        ));
        let (in_pkts, _in_stderr) =
            probe_packets(&job.ffprobe_path, &job.input, demuxer_extra_args, cancel)?;
        write_packets_csv(&dir.join("input_packets.csv"), &in_pkts)?;
        let decoded_audio = if has_audio {
            probe_decoded_audio_samples(&job.ffprobe_path, &job.input, demuxer_extra_args, cancel)
                .ok()
        } else {
            None
        };
        Some(analyze_media(
            &job.input,
            &meta,
            &in_pkts,
            decoded_audio,
            demuxer_mitigation.clone(),
        ))
    } else {
        None
    };

    let target_fps = if job.fps == "Auto" {
        ["r_frame_rate", "avg_frame_rate"]
            .iter()
            .filter_map(|k| video[*k].as_str())
            .find(|s| parse_fps(s).is_some())
            .ok_or("Could not detect frame rate; select FPS manually")?
            .to_owned()
    } else {
        job.fps.clone()
    };
    let target_hz = parse_fps(&target_fps).ok_or("Invalid target FPS")?;

    let src_duration =
        parse_duration(&meta["format"]["duration"]).or_else(|| parse_duration(&video["duration"]));
    let expected_secs = src_duration.map(|d| d / job.speed);

    let temp = parent.join(format!(
        ".ts-rebuild-{}-{stamp}.part.mp4",
        std::process::id()
    ));

    let args = build_ffmpeg_args(
        job,
        has_audio,
        &target_fps,
        target_hz,
        demuxer_extra_args,
        &temp,
    );
    let command_text = format_command_file(&job.ffmpeg_path, &args);
    let vf_str = if (job.speed - 1.0).abs() <= 0.00001 {
        format!("fps={target_fps}:start_time=0")
    } else {
        format!("setpts=PTS/{},fps={target_fps}:start_time=0", job.speed)
    };
    let af_str = if has_audio {
        build_audio_filter(job.speed, job.audio_sync, job.preserve_pitch)
    } else {
        "None (video only)".to_owned()
    };
    let filter_graph = format!("-vf {vf_str}\n-af {af_str}");

    let _ = tx.send(WorkerEvent::CommandInfo {
        command: command_text.clone(),
        version: versions.clone(),
        filter_graph: filter_graph.clone(),
        input_format: input_format.clone(),
        raw_src_v_dur: raw_src_v_dur.clone(),
        raw_src_a_dur: raw_src_a_dur.clone(),
        parsed_src_v_dur: src_v_dur,
        parsed_src_a_dur: src_a_dur,
        demuxer_mitigation: demuxer_mitigation.clone(),
    });
    if let Some(dir) = &diag_dir {
        let _ = fs::write(dir.join("ffmpeg_command.txt"), &command_text);
    }

    let result = (|| -> Result<CompletionInfo, String> {
        let mut cmd = hidden_command(&job.ffmpeg_path);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if cancel.load(Ordering::Relaxed) {
            return Err("Conversion cancelled".into());
        }

        let _ = tx.send(WorkerEvent::Info(format!(
            "Starting {} full rebuild (no stream copy)…",
            job.encoder.label()
        )));

        let start_time = Instant::now();
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to launch FFmpeg: {e}"))?;

        let stdout = child.stdout.take().ok_or("Missing FFmpeg stdout")?;
        let stderr = child.stderr.take().ok_or("Missing FFmpeg stderr")?;

        let progress_tx = tx.clone();
        let temp_for_size = temp.clone();
        let progress_thread = thread::spawn(move || {
            let mut processed_secs = 0.0_f64;
            let mut speed_text = String::from("—");
            let mut reported_bytes = 0_u64;

            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some((k, v)) = line.split_once('=') {
                    let v = v.trim();
                    match k.trim() {
                        "out_time_us" => {
                            if let Ok(us) = v.parse::<f64>() {
                                processed_secs = (us / 1_000_000.0).max(0.0);
                            }
                        }
                        "total_size" => {
                            if let Ok(b) = v.parse::<u64>() {
                                reported_bytes = b;
                            }
                        }
                        "speed" => {
                            if !v.is_empty() && v != "N/A" {
                                speed_text = v.to_owned();
                            }
                        }
                        "progress" => {
                            let elapsed_secs = start_time.elapsed().as_secs_f64();
                            let fraction = expected_secs
                                .map(|d| (processed_secs / d).clamp(0.0, 0.99) as f32)
                                .unwrap_or(0.0);
                            let eta_secs = expected_secs.and_then(|exp| {
                                let remaining = (exp - processed_secs).max(0.0);
                                let spd = speed_text
                                    .trim_end_matches('x')
                                    .parse::<f64>()
                                    .ok()
                                    .filter(|s| *s > 0.01);
                                spd.map(|s| remaining / s).or_else(|| {
                                    (fraction > 0.01)
                                        .then(|| (elapsed_secs / fraction as f64) - elapsed_secs)
                                })
                            });
                            let output_bytes = fs::metadata(&temp_for_size)
                                .map(|m| m.len())
                                .unwrap_or(reported_bytes);

                            let _ = progress_tx.send(WorkerEvent::Progress(ProgressUpdate {
                                fraction,
                                processed_secs,
                                expected_secs,
                                speed_text: speed_text.clone(),
                                elapsed_secs,
                                eta_secs,
                                output_bytes,
                                status_text: "Converting".into(),
                            }));
                        }
                        _ => {}
                    }
                }
            }
        });

        let log_tx = tx.clone();
        let stderr_log_path = full_log_path.clone();
        let log_thread = thread::spawn(move || {
            let mut tail = VecDeque::new();
            let mut file_writer = fs::File::create(&stderr_log_path)
                .ok()
                .map(std::io::BufWriter::new);
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Some(w) = &mut file_writer {
                    let _ = writeln!(w, "{line}");
                }
                if tail.len() >= 15 {
                    tail.pop_front();
                }
                tail.push_back(line.clone());
                let _ = log_tx.send(WorkerEvent::Info(line));
            }
            if let Some(w) = &mut file_writer {
                let _ = w.flush();
            }
            tail.into_iter().collect::<Vec<_>>().join("\n")
        });

        let status = wait_cancel(&mut child, cancel);
        let _ = progress_thread.join();
        let stderr_tail = log_thread.join().unwrap_or_default();

        if !status?.success() {
            if let (Some(dir), Some(in_a)) = (&diag_dir, &input_analysis) {
                write_diagnostics_reports(
                    job,
                    dir,
                    in_a,
                    None,
                    "Failed (FFmpeg exited with non-zero status)",
                    None,
                );
            }
            return Err(format!(
                "FFmpeg failed. If NVENC is unsupported for this stream/driver, switch to CPU libx264.\n{stderr_tail}"
            ));
        }

        let _ = tx.send(WorkerEvent::Progress(ProgressUpdate {
            fraction: 0.99,
            processed_secs: expected_secs.unwrap_or(0.0),
            expected_secs,
            speed_text: "—".into(),
            elapsed_secs: start_time.elapsed().as_secs_f64(),
            eta_secs: Some(0.0),
            output_bytes: fs::metadata(&temp).map(|m| m.len()).unwrap_or(0),
            status_text: "Analyzing output".into(),
        }));

        let (out_meta, out_probe_stderr) =
            probe_raw_with_stderr(&job.ffprobe_path, &temp, &[], cancel)?;
        let out_streams = out_meta["streams"].as_array();
        let out_v_stream =
            out_streams.and_then(|arr| arr.iter().find(|s| s["codec_type"] == "video"));
        let out_a_stream =
            out_streams.and_then(|arr| arr.iter().find(|s| s["codec_type"] == "audio"));
        let raw_out_v_dur = out_v_stream.and_then(|s| s["duration"].as_str().map(str::to_owned));
        let raw_out_a_dur = out_a_stream.and_then(|s| s["duration"].as_str().map(str::to_owned));
        let parsed_out_v_dur = raw_out_v_dur
            .as_deref()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|x| x.is_finite() && *x > 0.0);
        let parsed_out_a_dur = raw_out_a_dur
            .as_deref()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|x| x.is_finite() && *x > 0.0);
        let out_v_start = out_v_stream
            .and_then(|s| s["start_time"].as_str())
            .and_then(|s| s.parse::<f64>().ok());
        let out_a_start = out_a_stream
            .and_then(|s| s["start_time"].as_str())
            .and_then(|s| s.parse::<f64>().ok());
        let out_v_declared_frames = out_v_stream
            .and_then(|s| s["nb_frames"].as_str())
            .and_then(|s| s.parse::<u64>().ok());
        let out_probe_has_wrong_sample_count = out_probe_stderr
            .to_ascii_lowercase()
            .contains("wrong sample count");

        let src_dur_diff = input_analysis
            .as_ref()
            .and_then(|a| a.effective_duration_diff_v_minus_a)
            .map(|d| d / job.speed)
            .or_else(|| match (src_v_dur, src_a_dur) {
                (Some(vd), Some(ad)) => Some((vd - ad) / job.speed),
                _ => None,
            });
        let mut validation = validate_output(
            &out_meta,
            src_width,
            src_height,
            target_hz,
            has_audio,
            expected_secs,
            src_dur_diff,
        )?;
        if out_probe_has_wrong_sample_count {
            let msg = "Output MP4 itself reported 'wrong sample count' during FFprobe inspection.";
            validation.warning = Some(match validation.warning {
                Some(w) => format!("{w} {msg}"),
                None => msg.to_owned(),
            });
        }

        // Optional full output decode verification (FFmpeg decode to null)
        let decode_report = if job.full_decode_verify {
            let _ = tx.send(WorkerEvent::Progress(ProgressUpdate {
                fraction: 0.99,
                processed_secs: expected_secs.unwrap_or(0.0),
                expected_secs,
                speed_text: "—".into(),
                elapsed_secs: start_time.elapsed().as_secs_f64(),
                eta_secs: Some(0.0),
                output_bytes: fs::metadata(&temp).map(|m| m.len()).unwrap_or(0),
                status_text: "Analyzing output".into(),
            }));
            let _ = tx.send(WorkerEvent::Info(
                "Running optional full output decode verification (FFmpeg → null)…".into(),
            ));
            let rep = verify_output_decode(
                &job.ffmpeg_path,
                &job.ffprobe_path,
                &temp,
                out_v_declared_frames,
                has_audio,
                cancel,
            )?;
            if !rep.success || rep.has_wrong_sample_count || !rep.error_lines.is_empty() {
                let err_summary = format!(
                    "Output decode verification reported issues (exit={:?}, wrong_sample_count={}, stderr_lines={}).",
                    rep.exit_code,
                    rep.has_wrong_sample_count,
                    rep.error_lines.len()
                );
                let _ = tx.send(WorkerEvent::Info(err_summary.clone()));
                validation.warning = Some(match validation.warning {
                    Some(w) => format!("{w} {err_summary}"),
                    None => err_summary,
                });
            } else {
                let _ = tx.send(WorkerEvent::Info(format!(
                    "Output decode verification passed (exit 0, 0 decode errors, no 'wrong sample count', V_decoded={:?}/{:?} frames, A_pcm={:?} samples).",
                    rep.decoded_video_frames, rep.declared_video_frames, rep.decoded_pcm_samples
                )));
            }
            Some(rep)
        } else {
            None
        };

        if recovery_incomplete {
            let extra = "Source recovery incomplete: malformed sample index left some declared source samples inaccessible. Output synchronization remains uncertain; verify in your editor.";
            validation.warning = Some(match validation.warning {
                Some(w) => format!("{w} {extra}"),
                None => extra.to_owned(),
            });
        } else if has_wrong_sample_count && validation.warning.is_none() {
            let _ = tx.send(WorkerEvent::Info(
                "Output timestamp validation passed. Note: source had a malformed sample index; output synchronization remains uncertain until verified in your editor.".into(),
            ));
        }

        let output_container_integrity = if out_probe_has_wrong_sample_count {
            "Malformed ('wrong sample count' present in output MP4)".to_owned()
        } else if !out_probe_stderr.trim().is_empty() {
            format!(
                "Valid MP4 with {} FFprobe warning(s) (no 'wrong sample count')",
                out_probe_stderr.lines().count()
            )
        } else {
            format!(
                "Clean MP4 (H.264{}, 0 FFprobe warnings, no 'wrong sample count')",
                if has_audio { " + AAC" } else { "" }
            )
        };

        let output_decoding_integrity = match &decode_report {
            Some(rep)
                if rep.success && !rep.has_wrong_sample_count && rep.error_lines.is_empty() =>
            {
                let v_str = match (rep.decoded_video_frames, rep.declared_video_frames) {
                    (Some(dec), Some(decl)) => format!("V: {dec}/{decl} frames"),
                    (Some(dec), None) => format!("V: {dec} frames"),
                    _ => "V: ok".into(),
                };
                let a_str = match (rep.decoded_pcm_samples, rep.audio_sample_rate) {
                    (Some(pcm), Some(sr)) if sr > 0 => {
                        format!(
                            ", A: {pcm} PCM samples ({:.3}s @ {sr} Hz)",
                            pcm as f64 / sr as f64
                        )
                    }
                    _ if !has_audio => ", video only".into(),
                    _ => String::new(),
                };
                format!("Passed (exit 0, 0 decode errors, {v_str}{a_str})")
            }
            Some(rep) => format!(
                "Failed/Warnings (exit={:?}, wrong_sample_count={}, {} error/warning line(s))",
                rep.exit_code,
                rep.has_wrong_sample_count,
                rep.error_lines.len()
            ),
            None => "Skipped (enable 'Full Output Decode Verification' in settings)".to_owned(),
        };

        let output_timestamp_alignment = match (parsed_out_v_dur, parsed_out_a_dur) {
            (Some(vd), Some(ad)) => {
                let vs = out_v_start.unwrap_or(0.0);
                let as_ = out_a_start.unwrap_or(0.0);
                let diff = vd - ad;
                let status_prefix = if diff.abs() > 0.25 {
                    format!("Discrepancy of {:.3}s", diff.abs())
                } else {
                    format!("Aligned within {:.3}s", diff.abs())
                };
                format!(
                    "{status_prefix} (V: {vs:.3}→{:.3}s [{vd:.3}s], A: {as_:.3}→{:.3}s [{ad:.3}s]; lip-sync unverified)",
                    vs + vd,
                    as_ + ad
                )
            }
            (Some(vd), None) => format!("Video only ({vd:.3}s)"),
            _ => "Unavailable".to_owned(),
        };

        let verification = VerificationResults {
            source_container_integrity,
            source_packet_accessibility,
            output_container_integrity,
            output_decoding_integrity,
            output_timestamp_alignment,
            decode_report,
        };

        if cancel.load(Ordering::Relaxed) {
            return Err("Conversion cancelled".into());
        }
        if job.output.exists() {
            return Err("Output filename now exists; refusing to overwrite".into());
        }

        fs::rename(&temp, &job.output).map_err(|e| format!("Cannot finalize MP4: {e}"))?;

        if let (Some(dir), Some(in_a)) = (&diag_dir, &input_analysis) {
            let _ = tx.send(WorkerEvent::Progress(ProgressUpdate {
                fraction: 0.99,
                processed_secs: expected_secs.unwrap_or(0.0),
                expected_secs,
                speed_text: "—".into(),
                elapsed_secs: start_time.elapsed().as_secs_f64(),
                eta_secs: Some(0.0),
                output_bytes: fs::metadata(&job.output).map(|m| m.len()).unwrap_or(0),
                status_text: "Generating diagnostics".into(),
            }));
            let _ = tx.send(WorkerEvent::Info(
                "Diagnostics: scanning output packets, decoded PCM samples, and writing sync reports…".into(),
            ));
            if let Some(rep) = &verification.decode_report {
                let _ = fs::write(dir.join("output_decode_stderr.log"), &rep.raw_stderr);
            }
            if let Ok(pretty) = serde_json::to_string_pretty(&out_meta) {
                let _ = fs::write(dir.join("output_metadata.json"), pretty);
            }
            let (out_pkts, _out_stderr) =
                probe_packets(&job.ffprobe_path, &job.output, &[], cancel)?;
            write_packets_csv(&dir.join("output_packets.csv"), &out_pkts)?;
            let out_decoded_audio = if has_audio {
                probe_decoded_audio_samples(&job.ffprobe_path, &job.output, &[], cancel).ok()
            } else {
                None
            };
            let out_a = analyze_media(&job.output, &out_meta, &out_pkts, out_decoded_audio, None);
            write_diagnostics_reports(
                job,
                dir,
                in_a,
                Some(&out_a),
                "Completed",
                validation.warning.as_deref(),
            );
        }

        let final_size = fs::metadata(&job.output)
            .map(|m| format_bytes(m.len()))
            .unwrap_or_default();

        Ok(CompletionInfo {
            output: job.output.clone(),
            summary: format!(
                "{} · {} · {}",
                validation.summary,
                final_size,
                format_clock(start_time.elapsed().as_secs_f64())
            ),
            warning: validation.warning,
            diagnostics_dir: diag_dir.clone(),
            full_log_path: full_log_path.clone(),
            ffmpeg_command: command_text.clone(),
            ffmpeg_version: versions.clone(),
            filter_graph: filter_graph.clone(),
            input_format,
            raw_src_v_dur,
            raw_src_a_dur,
            parsed_src_v_dur: src_v_dur,
            parsed_src_a_dur: src_a_dur,
            raw_out_v_dur,
            raw_out_a_dur,
            parsed_out_v_dur,
            parsed_out_a_dur,
            demuxer_mitigation,
            verification,
        })
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn verify_output_decode(
    ffmpeg_exe: &Path,
    ffprobe_exe: &Path,
    output_mp4: &Path,
    declared_video_frames: Option<u64>,
    has_audio: bool,
    cancel: &AtomicBool,
) -> Result<DecodeCheckReport, String> {
    let mut cmd = hidden_command(ffmpeg_exe);
    cmd.args([
        "-hide_banner",
        "-nostdin",
        "-v",
        "warning",
        "-nostats",
        "-progress",
        "pipe:1",
        "-i",
    ])
    .arg(output_mp4)
    .args(["-map", "0:v:0"]);
    if has_audio {
        cmd.args(["-map", "0:a:0"]);
    }
    let mut child = cmd
        .args(["-f", "null", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to launch FFmpeg decode verification: {e}"))?;

    let mut stdout = child.stdout.take().ok_or("Missing FFmpeg stdout")?;
    let mut stderr = child.stderr.take().ok_or("Missing FFmpeg stderr")?;
    let out_h = thread::spawn(move || {
        let mut buf = Vec::new();
        stdout.read_to_end(&mut buf).map(|_| buf)
    });
    let err_h = thread::spawn(move || {
        let mut buf = Vec::new();
        stderr.read_to_end(&mut buf).map(|_| buf)
    });

    let status = wait_cancel(&mut child, cancel)?;
    let out = out_h
        .join()
        .map_err(|_| "Decode verification stdout reader failed".to_owned())?
        .map_err(|e| e.to_string())?;
    let err = err_h
        .join()
        .map_err(|_| "Decode verification stderr reader failed".to_owned())?
        .map_err(|e| e.to_string())?;

    let mut decoded_video_frames: Option<u64> = None;
    for line in String::from_utf8_lossy(&out).lines() {
        if let Some((k, v)) = line.split_once('=') {
            if k.trim() == "frame" {
                if let Ok(n) = v.trim().parse::<u64>() {
                    decoded_video_frames = Some(n);
                }
            }
        }
    }

    let raw_stderr = String::from_utf8_lossy(&err).into_owned();
    let error_lines: Vec<String> = raw_stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect();
    let has_wrong_sample_count = raw_stderr
        .to_ascii_lowercase()
        .contains("wrong sample count");

    let audio_cov = if has_audio {
        probe_decoded_audio_samples(ffprobe_exe, output_mp4, &[], cancel).ok()
    } else {
        None
    };

    Ok(DecodeCheckReport {
        exit_code: status.code(),
        success: status.success(),
        has_wrong_sample_count,
        error_lines,
        decoded_video_frames,
        declared_video_frames,
        decoded_audio_frames: audio_cov.as_ref().map(|a| a.decoded_frame_count),
        decoded_pcm_samples: audio_cov.as_ref().map(|a| a.total_pcm_samples),
        audio_sample_rate: audio_cov.and_then(|a| a.sample_rate),
        raw_stderr,
    })
}

fn write_diagnostics_reports(
    job: &Job,
    dir: &Path,
    input: &MediaAnalysis,
    output: Option<&MediaAnalysis>,
    status_line: &str,
    warning: Option<&str>,
) {
    let ts_json = build_timestamp_analysis_json(input, output);
    if let Ok(pretty) = serde_json::to_string_pretty(&ts_json) {
        let _ = fs::write(dir.join("timestamp_analysis.json"), pretty);
    }
    let sync_report = format_sync_report(input, output);
    let _ = fs::write(dir.join("sync_report.txt"), sync_report);
    let summary = format_summary(job, dir, input, output, status_line, warning);
    let _ = fs::write(dir.join("summary.txt"), summary);
}

struct ValidationReport {
    summary: String,
    warning: Option<String>,
}

fn validate_output(
    out: &Value,
    expected_width: u64,
    expected_height: u64,
    expected_hz: f64,
    expect_audio: bool,
    expected_duration: Option<f64>,
    source_v_minus_a: Option<f64>,
) -> Result<ValidationReport, String> {
    let fmt_name = out["format"]["format_name"].as_str().unwrap_or("");
    if !fmt_name.contains("mp4") {
        return Err(format!(
            "Output validation failed: unexpected container '{fmt_name}'"
        ));
    }

    let streams = out["streams"]
        .as_array()
        .ok_or("Output validation failed: no streams found")?;

    let v_stream = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["codec_name"] == "h264")
        .ok_or("Output validation failed: missing H.264 video stream")?;

    let out_w = v_stream["width"].as_u64().unwrap_or(0);
    let out_h = v_stream["height"].as_u64().unwrap_or(0);
    if expected_width > 0
        && expected_height > 0
        && (out_w != expected_width || out_h != expected_height)
    {
        return Err(format!(
            "Output validation failed: resolution mismatch ({out_w}×{out_h}, expected {expected_width}×{expected_height})"
        ));
    }

    let out_fps = v_stream["avg_frame_rate"]
        .as_str()
        .and_then(parse_fps)
        .or_else(|| v_stream["r_frame_rate"].as_str().and_then(parse_fps));

    let total_dur = parse_duration(&out["format"]["duration"])
        .ok_or("Output validation failed: missing or zero duration")?;

    let mut warnings = Vec::new();

    if let Some(fps) = out_fps {
        if (fps - expected_hz).abs() > 0.5 {
            warnings.push(format!(
                "Output FPS ({fps:.3}) differs from target ({expected_hz:.3})."
            ));
        }
    }

    if let Some(exp) = expected_duration {
        if (total_dur - exp).abs() > (exp * 0.05).max(2.0) {
            warnings.push(format!(
                "Output duration ({}) differs from expected ({}).",
                format_clock(total_dur),
                format_clock(exp)
            ));
        }
    }

    if expect_audio {
        let a_stream = streams
            .iter()
            .find(|s| s["codec_type"] == "audio" && s["codec_name"] == "aac")
            .ok_or("Output validation failed: missing AAC audio stream")?;

        if let (Some(vd), Some(ad)) = (
            parse_duration(&v_stream["duration"]),
            parse_duration(&a_stream["duration"]),
        ) {
            let signed_diff = vd - ad;
            let diff = signed_diff.abs();
            if diff > 0.25 {
                let origin_note = match source_v_minus_a {
                    Some(sd) if (sd - signed_diff).abs() < 0.15 => format!(
                        " Source already had a {:.3}s stream duration difference.",
                        sd.abs()
                    ),
                    Some(sd) => format!(
                        " Source stream duration difference was {:.3}s (changed during conversion).",
                        sd.abs()
                    ),
                    None => String::new(),
                };
                warnings.push(format!(
                    "Audio/video stream duration discrepancy of {diff:.3}s detected (V: {vd:.3}s, A: {ad:.3}s).{origin_note} Verify sync in your editor."
                ));
            }
        }
    }

    let warning = if warnings.is_empty() {
        None
    } else {
        Some(warnings.join(" "))
    };

    Ok(ValidationReport {
        summary: format!(
            "Validated MP4 ({out_w}×{out_h}, {:.3} fps, {})",
            out_fps.unwrap_or(expected_hz),
            format_clock(total_dur)
        ),
        warning,
    })
}
