use crate::media::pipeline::{
    format_clock, hidden_command, parse_fps, wait_cancel, Job, VerificationResults,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    env, fs,
    io::{BufReader, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::AtomicBool,
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

const MPEGTS_WRAP_THRESHOLD_SECS: f64 = 80_000.0; // 2^33 / 90000 ≈ 95443.718 s
const MPEGTS_33BIT_MOD: i64 = 1_i64 << 33; // 8,589,934,592 (90 kHz)

#[derive(Clone, Debug)]
pub struct TransportScanReport {
    pub packet_size: usize,
    pub total_packets: u64,
    pub tei_error_packets: u64,
    pub cc_error_events: u64,
    pub estimated_missing_ts_packets: u64,
    pub pcr_count: u64,
    pub pcr_discontinuity_flags: u64,
    pub pcr_jump_events: u64,
    pub pcr_wraparound_events: u64,
}

#[derive(Clone, Debug)]
pub struct AvSyncStats {
    pub sample_count: usize,
    pub mean_ms: f64,
    pub min_ms: f64,
    pub max_ms: f64,
    pub std_ms: f64,
    pub exceed_45ms_count: usize,
}

#[derive(Clone, Debug)]
pub struct PacketRecord {
    pub index: usize,
    pub stream_index: i64,
    pub codec_type: String,
    pub pts: Option<i64>,
    pub pts_time: Option<f64>,
    pub dts: Option<i64>,
    pub dts_time: Option<f64>,
    pub duration: Option<i64>,
    pub duration_time: Option<f64>,
    pub size: String,
    pub pos: String,
    pub flags: String,
    pub skip_samples: u64,
    pub discard_padding: u64,
    pub side_data_summary: String,
}

#[derive(Clone, Debug)]
pub struct StreamTimeline {
    pub stream_index: Option<i64>,
    pub codec_name: String,
    pub time_base: String,
    pub container_start_time: Option<f64>,
    pub container_duration: Option<f64>,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub r_frame_rate: Option<String>,
    pub avg_frame_rate: Option<String>,
    pub nominal_fps: Option<f64>,
    pub sample_rate: Option<u64>,
    pub channels: Option<u64>,
    pub channel_layout: Option<String>,
    pub initial_padding: u64,

    pub packet_count: usize,
    pub missing_pts_count: usize,
    pub missing_dts_count: usize,
    pub corrupt_packet_count: usize,
    pub discard_packet_count: usize,
    pub total_skip_samples: u64,
    pub total_discard_padding: u64,

    pub dts_monotonic: bool,
    pub dts_non_monotonic_count: usize,
    pub bframe_pts_reorder_count: usize,
    pub discontinuity_count: usize,
    pub wraparound_detected: bool,

    pub first_pts_time: Option<f64>,
    pub last_pts_time: Option<f64>,
    pub last_pts_plus_dur: Option<f64>,
    pub effective_start: Option<f64>,
    pub effective_end: Option<f64>,
    pub effective_duration: Option<f64>,
    pub total_packet_duration_sum: f64,
    pub median_pts_delta_secs: Option<f64>,
    pub estimated_missing_intervals_count: usize,
    pub estimated_missing_duration_secs: f64,
}

#[derive(Clone, Debug)]
pub struct CheckpointRow {
    pub label: &'static str,
    pub target_time: f64,
    pub video_pts: Option<f64>,
    pub audio_pts: Option<f64>,
    pub av_offset: Option<f64>,
    pub video_frames_covered: usize,
    pub video_expected_frames: Option<f64>,
    pub audio_duration_covered: f64,
    pub audio_coverage_diff: f64,
}

#[derive(Clone, Debug)]
pub struct DecodedAudioCoverage {
    pub decoded_frame_count: u64,
    pub total_pcm_samples: u64,
    pub sample_rate: Option<u64>,
    pub decoded_duration_secs: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct Mp4TrackTableInfo {
    pub track_index: usize,
    pub stsz_sample_count: Option<u32>,
    pub stco_chunk_count: Option<u32>,
    pub stsc_computed_samples: Option<u64>,
    pub stsc_entry_count: Option<u32>,
    pub stts_total_samples: Option<u64>,
    pub ctts_total_samples: Option<u64>,
    pub elst_entries: Vec<(u64, i64)>,
    pub mdhd_timescale: Option<u32>,
    pub mdhd_duration: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct MediaAnalysis {
    pub path: String,
    pub format_name: String,
    pub container_start_time: Option<f64>,
    pub container_duration: Option<f64>,
    pub video: Option<StreamTimeline>,
    pub audio: Option<StreamTimeline>,
    /// Sign convention: Audio_start - Video_start (+ = audio starts later than video)
    pub initial_av_offset: Option<f64>,
    /// Sign convention: Audio_end - Video_end (+ = audio ends later, - = audio ends earlier)
    pub final_av_boundary_diff: Option<f64>,
    /// Sign convention: Video_effective_duration - Audio_effective_duration
    pub effective_duration_diff_v_minus_a: Option<f64>,
    pub av_sync_stats: Option<AvSyncStats>,
    pub transport_scan: Option<TransportScanReport>,
    pub mp4_sample_tables: Vec<Mp4TrackTableInfo>,
    pub decoded_audio: Option<DecodedAudioCoverage>,
    pub demuxer_mitigation: Option<String>,
    pub checkpoints: Vec<CheckpointRow>,
}

fn try_init_writable_dir(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write_probe");
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub fn create_diagnostic_dir() -> Result<PathBuf, String> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let stamp = format_utc_timestamp(secs);
    let folder_name = format!("conversion_{stamp}");

    let mut bases: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            bases.push(dir.to_path_buf());
        }
    }
    if let Some(local_app) = env::var_os("LOCALAPPDATA").or_else(|| env::var_os("APPDATA")) {
        bases.push(PathBuf::from(local_app).join("TS Rebuild"));
    }

    for base in bases {
        let dir = base.join("logs").join(&folder_name);
        if try_init_writable_dir(&dir) {
            return Ok(dir);
        }
    }

    Err("Cannot create a writable diagnostic logs folder".into())
}

fn format_utc_timestamp(epoch_secs: u64) -> String {
    // Civil date from Unix timestamp (Howard Hinnant's algorithm)
    let days = (epoch_secs / 86400) as i64;
    let rem = epoch_secs % 86400;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);

    format!("{year:04}{m:02}{d:02}_{hh:02}{mm:02}{ss:02}")
}

pub fn capture_versions(ffmpeg: &Path, ffprobe: &Path) -> String {
    let mut out = String::new();
    for (label, exe) in [("FFmpeg", ffmpeg), ("FFprobe", ffprobe)] {
        out.push_str(&format!("=== {label} ({}) ===\n", exe.display()));
        match hidden_command(exe)
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
        {
            Ok(res) => {
                out.push_str(&String::from_utf8_lossy(&res.stdout));
                if !res.stderr.is_empty() {
                    out.push_str("\n[stderr]\n");
                    out.push_str(&String::from_utf8_lossy(&res.stderr));
                }
            }
            Err(e) => out.push_str(&format!("Failed to execute: {e}\n")),
        }
        out.push('\n');
    }
    out
}

pub fn format_command_file(ffmpeg: &Path, args: &[String]) -> String {
    let mut one_line = quote_arg(&ffmpeg.display().to_string());
    for a in args {
        one_line.push(' ');
        one_line.push_str(&quote_arg(a));
    }
    let mut text = String::new();
    text.push_str("# One-line command\n");
    text.push_str(&one_line);
    text.push_str("\n\n# Arguments (one per line)\n");
    text.push_str(&ffmpeg.display().to_string());
    text.push('\n');
    for a in args {
        text.push_str("  ");
        text.push_str(a);
        text.push('\n');
    }
    text
}

fn quote_arg(s: &str) -> String {
    if s.contains([' ', '\t', '"']) {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        s.to_owned()
    }
}

/// Probe full packets JSON from FFprobe, strictly capturing stdout separately from stderr.
pub fn probe_packets(
    ffprobe_exe: &Path,
    path: &Path,
    extra_input_args: &[&str],
    cancel: &AtomicBool,
) -> Result<(Vec<PacketRecord>, String), String> {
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
        .args(["-show_packets", "-of", "json"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFprobe packet scan unavailable: {e}"))?;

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
        .map_err(|_| "FFprobe packet stdout reader failed".to_owned())?
        .map_err(|e| e.to_string())?;
    let err = err_handle
        .join()
        .map_err(|_| "FFprobe packet stderr reader failed".to_owned())?
        .map_err(|e| e.to_string())?;

    let stderr_str = String::from_utf8_lossy(&err).into_owned();
    if !status?.success() {
        return Err(format!("FFprobe packet scan failed: {}", stderr_str.trim()));
    }

    let val: Value =
        serde_json::from_slice(&out).map_err(|e| format!("Invalid FFprobe packets JSON: {e}"))?;
    let empty = Vec::new();
    let arr = val["packets"].as_array().unwrap_or(&empty);

    let mut records = Vec::with_capacity(arr.len());
    for (idx, p) in arr.iter().enumerate() {
        let mut skip_samples = 0_u64;
        let mut discard_padding = 0_u64;
        let mut sd_parts = Vec::new();
        if let Some(sds) = p["side_data_list"].as_array() {
            for sd in sds {
                let kind = sd["side_data_type"].as_str().unwrap_or("unknown");
                if let Some(sk) = sd["skip_samples"].as_u64() {
                    skip_samples += sk;
                }
                if let Some(dp) = sd["discard_padding"].as_u64() {
                    discard_padding += dp;
                }
                if kind == "Skip Samples" {
                    sd_parts.push(format!(
                        "skip_samples={};discard_padding={}",
                        sd["skip_samples"].as_u64().unwrap_or(0),
                        sd["discard_padding"].as_u64().unwrap_or(0)
                    ));
                } else {
                    sd_parts.push(kind.to_owned());
                }
            }
        }

        records.push(PacketRecord {
            index: idx,
            stream_index: p["stream_index"].as_i64().unwrap_or(-1),
            codec_type: p["codec_type"].as_str().unwrap_or("unknown").to_owned(),
            pts: p["pts"].as_i64(),
            pts_time: parse_f64(&p["pts_time"]),
            dts: p["dts"].as_i64(),
            dts_time: parse_f64(&p["dts_time"]),
            duration: p["duration"].as_i64(),
            duration_time: parse_f64(&p["duration_time"]),
            size: p["size"].as_str().unwrap_or("").to_owned(),
            pos: p["pos"].as_str().unwrap_or("").to_owned(),
            flags: p["flags"].as_str().unwrap_or("").to_owned(),
            skip_samples,
            discard_padding,
            side_data_summary: sd_parts.join("|"),
        });
    }

    Ok((records, stderr_str))
}

pub fn write_packets_csv(path: &Path, packets: &[PacketRecord]) -> Result<(), String> {
    let file = fs::File::create(path).map_err(|e| format!("Cannot write CSV: {e}"))?;
    let mut w = std::io::BufWriter::new(file);
    writeln!(
        w,
        "packet_index,stream_index,codec_type,pts,pts_time,dts,dts_time,duration,duration_time,size,pos,flags,skip_samples,discard_padding,side_data"
    )
    .map_err(|e| e.to_string())?;

    for p in packets {
        writeln!(
            w,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},\"{}\"",
            p.index,
            p.stream_index,
            p.codec_type,
            opt_i64(p.pts),
            opt_f64(p.pts_time),
            opt_i64(p.dts),
            opt_f64(p.dts_time),
            opt_i64(p.duration),
            opt_f64(p.duration_time),
            p.size,
            p.pos,
            p.flags,
            p.skip_samples,
            p.discard_padding,
            p.side_data_summary.replace('"', "\"\"")
        )
        .map_err(|e| e.to_string())?;
    }
    w.flush().map_err(|e| e.to_string())
}

/// Decode audio frames via FFprobe to count exact decoded PCM samples (`nb_samples`)
/// separately from container packet counts.
pub fn probe_decoded_audio_samples(
    ffprobe_exe: &Path,
    path: &Path,
    extra_input_args: &[&str],
    cancel: &AtomicBool,
) -> Result<DecodedAudioCoverage, String> {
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
            "-select_streams",
            "a:0",
            "-show_entries",
            "frame=nb_samples,sample_rate",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFprobe audio frame scan unavailable: {e}"))?;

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
        .map_err(|_| "FFprobe audio stdout reader failed".to_owned())?
        .map_err(|e| e.to_string())?;
    let _ = err_handle.join();
    if !status?.success() {
        return Err("FFprobe decoded audio scan failed".into());
    }

    let mut decoded_frame_count = 0_u64;
    let mut total_pcm_samples = 0_u64;
    let mut sample_rate: Option<u64> = None;

    for line in String::from_utf8_lossy(&out).lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split(',');
        let p0 = parts.next().and_then(|s| s.trim().parse::<u64>().ok());
        let p1 = parts.next().and_then(|s| s.trim().parse::<u64>().ok());
        // ffprobe outputs sample_rate,nb_samples or nb_samples,sample_rate depending on entry order;
        // sample_rate is >= 8000 while AAC/PCM frame nb_samples is typically <= 4096.
        match (p0, p1) {
            (Some(a), Some(b)) => {
                let (sr, nb) = if a >= 8000 && b <= 8192 {
                    (a, b)
                } else {
                    (b, a)
                };
                if sample_rate.is_none() && sr > 0 {
                    sample_rate = Some(sr);
                }
                decoded_frame_count += 1;
                total_pcm_samples += nb;
            }
            (Some(nb), None) => {
                decoded_frame_count += 1;
                total_pcm_samples += nb;
            }
            _ => {}
        }
    }

    let decoded_duration_secs = sample_rate
        .filter(|&sr| sr > 0)
        .map(|sr| total_pcm_samples as f64 / sr as f64);

    Ok(DecodedAudioCoverage {
        decoded_frame_count,
        total_pcm_samples,
        sample_rate,
        decoded_duration_secs,
    })
}

pub fn analyze_media(
    path: &Path,
    meta: &Value,
    packets: &[PacketRecord],
    decoded_audio: Option<DecodedAudioCoverage>,
    demuxer_mitigation: Option<String>,
) -> MediaAnalysis {
    let format_name = meta["format"]["format_name"]
        .as_str()
        .unwrap_or("unknown")
        .to_owned();
    let container_start_time = parse_f64(&meta["format"]["start_time"]);
    let container_duration = parse_f64(&meta["format"]["duration"]);

    let empty = Vec::new();
    let streams = meta["streams"].as_array().unwrap_or(&empty);
    let v_meta = streams.iter().find(|s| s["codec_type"] == "video");
    let a_meta = streams.iter().find(|s| s["codec_type"] == "audio");

    let v_stream_idx = v_meta.and_then(|s| s["index"].as_i64());
    let a_stream_idx = a_meta.and_then(|s| s["index"].as_i64());

    let v_packets: Vec<&PacketRecord> = packets
        .iter()
        .filter(|p| {
            p.codec_type == "video" && v_stream_idx.map_or(true, |idx| p.stream_index == idx)
        })
        .collect();
    let a_packets: Vec<&PacketRecord> = packets
        .iter()
        .filter(|p| {
            p.codec_type == "audio" && a_stream_idx.map_or(true, |idx| p.stream_index == idx)
        })
        .collect();

    let video = v_meta.map(|m| analyze_stream(m, &v_packets, true));
    let audio = a_meta.map(|m| analyze_stream(m, &a_packets, false));

    let initial_av_offset = match (&video, &audio) {
        (Some(v), Some(a)) => match (v.effective_start, a.effective_start) {
            (Some(vs), Some(as_)) => Some(as_ - vs),
            _ => None,
        },
        _ => None,
    };

    let final_av_boundary_diff = match (&video, &audio) {
        (Some(v), Some(a)) => match (v.effective_end, a.effective_end) {
            (Some(ve), Some(ae)) => Some(ae - ve),
            _ => None,
        },
        _ => None,
    };

    let effective_duration_diff_v_minus_a = match (&video, &audio) {
        (Some(v), Some(a)) => match (v.effective_duration, a.effective_duration) {
            (Some(vd), Some(ad)) => Some(vd - ad),
            _ => None,
        },
        _ => None,
    };

    let av_sync_stats = compute_av_sync_stats(&v_packets, &a_packets);
    let transport_scan = scan_transport_stream(path);
    let mp4_sample_tables = if format_name.contains("mp4") || format_name.contains("mov") {
        scan_mp4_sample_tables(path)
    } else {
        Vec::new()
    };
    let checkpoints = compute_checkpoints(video.as_ref(), audio.as_ref(), &v_packets, &a_packets);

    MediaAnalysis {
        path: path.display().to_string(),
        format_name,
        container_start_time,
        container_duration,
        video,
        audio,
        initial_av_offset,
        final_av_boundary_diff,
        effective_duration_diff_v_minus_a,
        av_sync_stats,
        transport_scan,
        mp4_sample_tables,
        decoded_audio,
        demuxer_mitigation,
        checkpoints,
    }
}

fn analyze_stream(meta: &Value, packets: &[&PacketRecord], is_video: bool) -> StreamTimeline {
    let stream_index = meta["index"].as_i64();
    let codec_name = meta["codec_name"].as_str().unwrap_or("unknown").to_owned();
    let time_base = meta["time_base"].as_str().unwrap_or("unknown").to_owned();
    let container_start_time = parse_f64(&meta["start_time"]);
    let container_duration = parse_f64(&meta["duration"]);

    let width = meta["width"].as_u64();
    let height = meta["height"].as_u64();
    let r_frame_rate = meta["r_frame_rate"].as_str().map(str::to_owned);
    let avg_frame_rate = meta["avg_frame_rate"].as_str().map(str::to_owned);
    let nominal_fps = r_frame_rate
        .as_deref()
        .and_then(parse_fps)
        .or_else(|| avg_frame_rate.as_deref().and_then(parse_fps));

    let sample_rate = meta["sample_rate"]
        .as_str()
        .and_then(|s| s.parse::<u64>().ok());
    let channels = meta["channels"].as_u64();
    let channel_layout = meta["channel_layout"].as_str().map(str::to_owned);
    let initial_padding = meta["initial_padding"].as_u64().unwrap_or(0);

    let mut missing_pts_count = 0usize;
    let mut missing_dts_count = 0usize;
    let mut corrupt_packet_count = 0usize;
    let mut discard_packet_count = 0usize;
    let mut total_skip_samples = 0u64;
    let mut total_discard_padding = 0u64;
    let mut dts_non_monotonic_count = 0usize;
    let mut bframe_pts_reorder_count = 0usize;
    let mut discontinuity_count = 0usize;
    let mut wraparound_detected = false;

    let expected_step = if is_video {
        nominal_fps.map(|f| 1.0 / f).unwrap_or(1.0 / 30.0)
    } else {
        sample_rate.map(|sr| 1024.0 / sr as f64).unwrap_or(0.021333)
    };

    let mut prev_dts: Option<f64> = None;
    let mut prev_pts_decode_order: Option<f64> = None;
    let mut total_packet_duration_sum = 0.0_f64;

    // Collect valid presentation intervals: (pts_time, duration_time, is_discard, skip_samples, discard_padding)
    let mut pres_packets: Vec<(f64, f64, bool, u64, u64)> = Vec::with_capacity(packets.len());

    for p in packets {
        if p.pts_time.is_none() {
            missing_pts_count += 1;
        }
        if p.dts_time.is_none() {
            missing_dts_count += 1;
        }
        if p.flags.contains('C') {
            corrupt_packet_count += 1;
        }
        let is_discard = p.flags.contains('D');
        if is_discard {
            discard_packet_count += 1;
        }
        total_skip_samples += p.skip_samples;
        total_discard_padding += p.discard_padding;

        // DTS monotonicity and discontinuity checks in decode order
        if let Some(dts) = p.dts_time {
            if let Some(pd) = prev_dts {
                let delta = dts - pd;
                if delta < -MPEGTS_WRAP_THRESHOLD_SECS {
                    wraparound_detected = true;
                    discontinuity_count += 1;
                } else if delta < -0.0005 {
                    dts_non_monotonic_count += 1;
                    if delta < -0.5 {
                        discontinuity_count += 1;
                    }
                } else if delta > (expected_step * 4.0).max(0.25) {
                    discontinuity_count += 1;
                }
            }
            prev_dts = Some(dts);
        }

        // Track B-frame PTS reordering (in decode order, PTS < prev_pts while DTS is monotonic)
        if let Some(pts) = p.pts_time {
            if let Some(pp) = prev_pts_decode_order {
                if pts < pp - 0.0005 {
                    bframe_pts_reorder_count += 1;
                }
            }
            prev_pts_decode_order = Some(pts);

            let dur = p
                .duration_time
                .filter(|d| *d > 0.0 && *d < 10.0)
                .unwrap_or(expected_step);
            if !is_discard {
                total_packet_duration_sum += dur;
            }
            pres_packets.push((pts, dur, is_discard, p.skip_samples, p.discard_padding));
        }
    }

    // Sort by PTS (presentation order) so B-frame reordering does not create false gaps!
    pres_packets.sort_by(|a, b| a.0.total_cmp(&b.0));

    let first_pts_time = pres_packets.first().map(|x| x.0);
    let last_pts_time = pres_packets.last().map(|x| x.0);
    let last_pts_plus_dur = pres_packets.last().map(|x| x.0 + x.1);

    // Effective presentation start/end accounting for AAC priming skip_samples & discard_padding
    let sr = sample_rate.unwrap_or(48_000) as f64;
    let first_non_discard = pres_packets
        .iter()
        .find(|x| !x.2)
        .or_else(|| pres_packets.first());
    let effective_start = first_non_discard.map(|x| {
        if !is_video && x.3 > 0 {
            x.0 + (x.3 as f64 / sr)
        } else {
            x.0
        }
    });
    let effective_end = pres_packets.last().map(|x| {
        let raw_end = x.0 + x.1;
        if !is_video && x.4 > 0 {
            (raw_end - (x.4 as f64 / sr)).max(x.0)
        } else {
            raw_end
        }
    });
    let effective_duration = match (effective_start, effective_end) {
        (Some(s), Some(e)) if e >= s => Some(e - s),
        _ => None,
    };

    // Median positive PTS delta (presentation order) for adaptive gap detection
    let mut pos_deltas: Vec<f64> = pres_packets
        .windows(2)
        .map(|w| w[1].0 - w[0].0)
        .filter(|d| *d > 0.0001 && *d < 5.0)
        .collect();
    pos_deltas.sort_by(f64::total_cmp);
    let median_pts_delta_secs = if pos_deltas.is_empty() {
        None
    } else {
        Some(pos_deltas[pos_deltas.len() / 2])
    };
    let cadence = median_pts_delta_secs.unwrap_or(expected_step);

    // Estimate missing intervals in presentation order
    let gap_threshold = (cadence * 1.75).max(0.050);
    let mut estimated_missing_intervals_count = 0usize;
    let mut estimated_missing_duration_secs = 0.0_f64;
    for pair in pres_packets.windows(2) {
        let prev_end = pair[0].0 + pair[0].1;
        let next_start = pair[1].0;
        let gap = next_start - prev_end;
        if gap > gap_threshold && gap < MPEGTS_WRAP_THRESHOLD_SECS {
            estimated_missing_intervals_count += 1;
            estimated_missing_duration_secs += gap;
        }
    }

    StreamTimeline {
        stream_index,
        codec_name,
        time_base,
        container_start_time,
        container_duration,
        width,
        height,
        r_frame_rate,
        avg_frame_rate,
        nominal_fps,
        sample_rate,
        channels,
        channel_layout,
        initial_padding,
        packet_count: packets.len(),
        missing_pts_count,
        missing_dts_count,
        corrupt_packet_count,
        discard_packet_count,
        total_skip_samples,
        total_discard_padding,
        dts_monotonic: dts_non_monotonic_count == 0,
        dts_non_monotonic_count,
        bframe_pts_reorder_count,
        discontinuity_count,
        wraparound_detected,
        first_pts_time,
        last_pts_time,
        last_pts_plus_dur,
        effective_start,
        effective_end,
        effective_duration,
        total_packet_duration_sum,
        median_pts_delta_secs,
        estimated_missing_intervals_count,
        estimated_missing_duration_secs,
    }
}

fn compute_av_sync_stats(
    v_packets: &[&PacketRecord],
    a_packets: &[&PacketRecord],
) -> Option<AvSyncStats> {
    let mut v_pts: Vec<f64> = v_packets.iter().filter_map(|p| p.pts_time).collect();
    let mut a_pts: Vec<f64> = a_packets
        .iter()
        .filter(|p| !p.flags.contains('D'))
        .filter_map(|p| p.pts_time)
        .collect();
    if v_pts.is_empty() || a_pts.is_empty() {
        return None;
    }
    v_pts.sort_by(f64::total_cmp);
    a_pts.sort_by(f64::total_cmp);

    let mut deltas_ms = Vec::with_capacity(v_pts.len());
    for vp in &v_pts {
        if let Some(ap) = nearest_time(&a_pts, *vp) {
            deltas_ms.push((ap - *vp) * 1000.0);
        }
    }
    if deltas_ms.is_empty() {
        return None;
    }

    let n = deltas_ms.len() as f64;
    let mean_ms = deltas_ms.iter().sum::<f64>() / n;
    let min_ms = deltas_ms.iter().copied().fold(f64::INFINITY, f64::min);
    let max_ms = deltas_ms.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let var = deltas_ms.iter().map(|d| (d - mean_ms).powi(2)).sum::<f64>() / n;
    let exceed_45ms_count = deltas_ms.iter().filter(|d| d.abs() > 45.0).count();

    Some(AvSyncStats {
        sample_count: deltas_ms.len(),
        mean_ms,
        min_ms,
        max_ms,
        std_ms: var.sqrt(),
        exceed_45ms_count,
    })
}

/// Lightweight 188/192-byte MPEG-TS transport-layer scanner for diagnostics.
/// Checks TEI errors, per-PID continuity counter (CC) gaps, PCR discontinuity
/// flags, PCR jumps (> 1s), and 33-bit PCR base wraparounds.
fn scan_transport_stream(path: &Path) -> Option<TransportScanReport> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(ext.as_str(), "ts" | "mts" | "m2ts") {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut probe = [0u8; 4096];
    let n = reader.read(&mut probe).ok()?;
    if n < 188 * 3 {
        return None;
    }

    let (packet_size, header_offset) = if (0..3).all(|i| probe[i * 188] == 0x47) {
        (188usize, 0usize)
    } else if n >= 192 * 3 && (0..3).all(|i| probe[i * 192 + 4] == 0x47) {
        (192usize, 4usize)
    } else {
        return None;
    };

    drop(reader);
    let file = fs::File::open(path).ok()?;
    let mut reader = BufReader::with_capacity(512 * 1024, file);

    let mut total_packets = 0_u64;
    let mut tei_error_packets = 0_u64;
    let mut cc_error_events = 0_u64;
    let mut estimated_missing_ts_packets = 0_u64;
    let mut pcr_count = 0_u64;
    let mut pcr_discontinuity_flags = 0_u64;
    let mut pcr_jump_events = 0_u64;
    let mut pcr_wraparound_events = 0_u64;

    // pid -> (last_cc, last_pcr_base_90k)
    let mut pid_state: HashMap<u16, (Option<u8>, Option<i64>)> = HashMap::new();
    let mut pkt_buf = vec![0u8; packet_size * 1024];
    let mut rem = 0usize;

    loop {
        let got = reader.read(&mut pkt_buf[rem..]).ok()?;
        if got == 0 {
            break;
        }
        let avail = rem + got;
        let full = (avail / packet_size) * packet_size;

        for chunk in pkt_buf[..full].chunks_exact(packet_size) {
            let p = &chunk[header_offset..header_offset + 188];
            if p[0] != 0x47 {
                continue;
            }
            total_packets += 1;
            let tei = (p[1] & 0x80) != 0;
            if tei {
                tei_error_packets += 1;
                continue;
            }
            let pid = (((p[1] & 0x1F) as u16) << 8) | (p[2] as u16);
            if pid == 0x1FFF {
                continue; // Null PID
            }

            let afc = (p[3] >> 4) & 0x03;
            let has_adaptation = (afc & 0x02) != 0;
            let has_payload = (afc & 0x01) != 0;
            let cc = p[3] & 0x0F;

            let mut discont_flag = false;
            let mut pcr_base: Option<i64> = None;

            if has_adaptation {
                let af_len = p[4] as usize;
                if af_len >= 1 && 5 + af_len <= 188 {
                    let flags = p[5];
                    discont_flag = (flags & 0x80) != 0;
                    if discont_flag {
                        pcr_discontinuity_flags += 1;
                    }
                    let has_pcr = (flags & 0x10) != 0;
                    if has_pcr && af_len >= 7 && !(p[5..11].iter().all(|&b| b == 0xFF)) {
                        let base = ((p[6] as i64) << 25)
                            | ((p[7] as i64) << 17)
                            | ((p[8] as i64) << 9)
                            | ((p[9] as i64) << 1)
                            | ((p[10] as i64) >> 7);
                        pcr_base = Some(base);
                        pcr_count += 1;
                    }
                }
            }

            let entry = pid_state.entry(pid).or_insert((None, None));
            if has_payload {
                if let Some(prev_cc) = entry.0 {
                    if !discont_flag {
                        let expected = (prev_cc + 1) & 0x0F;
                        if cc != expected && cc != prev_cc {
                            cc_error_events += 1;
                            let missing = if cc <= prev_cc {
                                16 + cc - prev_cc - 1
                            } else {
                                cc - prev_cc - 1
                            };
                            estimated_missing_ts_packets += missing as u64;
                        }
                    }
                }
                entry.0 = Some(cc);
            }

            if let Some(cur_pcr) = pcr_base {
                if let Some(prev_pcr) = entry.1 {
                    let raw_diff = cur_pcr - prev_pcr;
                    if raw_diff < -(MPEGTS_33BIT_MOD / 2) {
                        pcr_wraparound_events += 1;
                    } else if !discont_flag && raw_diff.abs() > 90_000 {
                        pcr_jump_events += 1;
                    }
                }
                entry.1 = Some(cur_pcr);
            }
        }

        rem = avail - full;
        if rem > 0 {
            pkt_buf.copy_within(full..avail, 0);
        }
    }

    Some(TransportScanReport {
        packet_size,
        total_packets,
        tei_error_packets,
        cc_error_events,
        estimated_missing_ts_packets,
        pcr_count,
        pcr_discontinuity_flags,
        pcr_jump_events,
        pcr_wraparound_events,
    })
}

/// Pure-Rust ISO BMFF (`moov`) inspector for diagnostic mode.
/// Reads only top-level box headers to locate `moov`, then extracts per-track
/// `stsc`, `stsz`, `stco`/`co64`, `elst`, and `mdhd` values to identify exact
/// sample-table mismatches (`wrong sample count`).
pub(crate) fn scan_mp4_sample_tables(path: &Path) -> Vec<Mp4TrackTableInfo> {
    use std::io::{Seek, SeekFrom};
    let Ok(mut file) = fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(file_len) = file.metadata().map(|m| m.len()) else {
        return Vec::new();
    };

    let mut pos = 0_u64;
    let mut moov_bytes: Option<Vec<u8>> = None;
    let mut hdr = [0u8; 16];
    while pos + 8 <= file_len {
        if file.seek(SeekFrom::Start(pos)).is_err() || file.read_exact(&mut hdr[..8]).is_err() {
            break;
        }
        let sz32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let box_type = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (box_size, header_len) = if sz32 == 1 && pos + 16 <= file_len {
            if file.read_exact(&mut hdr[8..16]).is_err() {
                break;
            }
            (
                u64::from_be_bytes([
                    hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
                ]),
                16_u64,
            )
        } else if sz32 == 0 {
            (file_len - pos, 8_u64)
        } else {
            (sz32, 8_u64)
        };
        if box_size < header_len || pos + box_size > file_len {
            break;
        }
        if &box_type == b"moov" {
            let payload_len = (box_size - header_len) as usize;
            if payload_len <= 64 * 1024 * 1024 {
                let mut buf = vec![0u8; payload_len];
                if file.read_exact(&mut buf).is_ok() {
                    moov_bytes = Some(buf);
                }
            }
            break;
        }
        pos += box_size;
    }

    let Some(moov) = moov_bytes else {
        return Vec::new();
    };

    let mut tracks = Vec::new();
    parse_moov_children(&moov, &mut tracks);
    tracks
}

fn read_u32_be(b: &[u8], off: usize) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_i32_be(b: &[u8], off: usize) -> Option<i32> {
    let s = b.get(off..off + 4)?;
    Some(i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64_be(b: &[u8], off: usize) -> Option<u64> {
    let s = b.get(off..off + 8)?;
    Some(u64::from_be_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn read_i64_be(b: &[u8], off: usize) -> Option<i64> {
    let s = b.get(off..off + 8)?;
    Some(i64::from_be_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn iter_boxes(data: &[u8]) -> Vec<(&[u8; 4], &[u8])> {
    let mut res = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let sz = read_u32_be(data, pos).unwrap_or(0) as usize;
        let typ: &[u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
        let box_len = if sz == 0 { data.len() - pos } else { sz };
        if box_len < 8 || pos + box_len > data.len() {
            break;
        }
        res.push((typ, &data[pos + 8..pos + box_len]));
        pos += box_len;
    }
    res
}

fn parse_moov_children(moov: &[u8], tracks: &mut Vec<Mp4TrackTableInfo>) {
    for (typ, payload) in iter_boxes(moov) {
        if typ == b"trak" {
            let mut info = Mp4TrackTableInfo {
                track_index: tracks.len(),
                stsz_sample_count: None,
                stco_chunk_count: None,
                stsc_computed_samples: None,
                stsc_entry_count: None,
                stts_total_samples: None,
                ctts_total_samples: None,
                elst_entries: Vec::new(),
                mdhd_timescale: None,
                mdhd_duration: None,
            };
            let mut stsc_raw: Vec<(u32, u32)> = Vec::new();
            parse_trak_recursive(payload, &mut info, &mut stsc_raw);
            if let Some(chunk_count) = info.stco_chunk_count {
                if !stsc_raw.is_empty() {
                    let mut sum = 0_u64;
                    for i in 0..stsc_raw.len() {
                        let first = stsc_raw[i].0;
                        let spc = stsc_raw[i].1 as u64;
                        let next_first = if i + 1 < stsc_raw.len() {
                            stsc_raw[i + 1].0
                        } else {
                            chunk_count.saturating_add(1)
                        };
                        if next_first > first {
                            sum = sum.saturating_add((next_first - first) as u64 * spc);
                        }
                    }
                    info.stsc_computed_samples = Some(sum);
                }
            }
            tracks.push(info);
        }
    }
}

fn parse_trak_recursive(data: &[u8], info: &mut Mp4TrackTableInfo, stsc_raw: &mut Vec<(u32, u32)>) {
    for (typ, payload) in iter_boxes(data) {
        match typ {
            b"edts" | b"mdia" | b"minf" | b"stbl" => {
                parse_trak_recursive(payload, info, stsc_raw);
            }
            b"mdhd" => {
                let ver = payload.first().copied().unwrap_or(0);
                if ver == 0 {
                    info.mdhd_timescale = read_u32_be(payload, 12);
                    info.mdhd_duration = read_u32_be(payload, 16).map(u64::from);
                } else if ver == 1 {
                    info.mdhd_timescale = read_u32_be(payload, 20);
                    info.mdhd_duration = read_u64_be(payload, 24);
                }
            }
            b"elst" => {
                let ver = payload.first().copied().unwrap_or(0);
                let cnt = read_u32_be(payload, 4).unwrap_or(0) as usize;
                for i in 0..cnt.min(16) {
                    if ver == 0 {
                        let base = 8 + i * 12;
                        if let (Some(sd), Some(mt)) =
                            (read_u32_be(payload, base), read_i32_be(payload, base + 4))
                        {
                            info.elst_entries.push((sd as u64, mt as i64));
                        }
                    } else if ver == 1 {
                        let base = 8 + i * 20;
                        if let (Some(sd), Some(mt)) =
                            (read_u64_be(payload, base), read_i64_be(payload, base + 8))
                        {
                            info.elst_entries.push((sd, mt));
                        }
                    }
                }
            }
            b"stsz" => {
                info.stsz_sample_count = read_u32_be(payload, 8);
            }
            b"stts" => {
                let cnt = read_u32_be(payload, 4).unwrap_or(0) as usize;
                let mut sum = 0_u64;
                for i in 0..cnt.min(500_000) {
                    if let Some(sc) = read_u32_be(payload, 8 + i * 8) {
                        sum = sum.saturating_add(sc as u64);
                    }
                }
                info.stts_total_samples = Some(sum);
            }
            b"ctts" => {
                let cnt = read_u32_be(payload, 4).unwrap_or(0) as usize;
                let mut sum = 0_u64;
                for i in 0..cnt.min(500_000) {
                    if let Some(sc) = read_u32_be(payload, 8 + i * 8) {
                        sum = sum.saturating_add(sc as u64);
                    }
                }
                info.ctts_total_samples = Some(sum);
            }
            b"stco" | b"co64" => {
                info.stco_chunk_count = read_u32_be(payload, 4);
            }
            b"stsc" => {
                let cnt = read_u32_be(payload, 4).unwrap_or(0);
                info.stsc_entry_count = Some(cnt);
                for i in 0..(cnt as usize).min(100_000) {
                    let base = 8 + i * 12;
                    if let (Some(first), Some(spc)) =
                        (read_u32_be(payload, base), read_u32_be(payload, base + 4))
                    {
                        stsc_raw.push((first, spc));
                    }
                }
            }
            _ => {}
        }
    }
}

fn compute_checkpoints(
    video: Option<&StreamTimeline>,
    audio: Option<&StreamTimeline>,
    v_packets: &[&PacketRecord],
    a_packets: &[&PacketRecord],
) -> Vec<CheckpointRow> {
    let (Some(v), Some(vs), Some(ve)) = (
        video,
        video.and_then(|s| s.effective_start),
        video.and_then(|s| s.effective_end),
    ) else {
        return Vec::new();
    };
    let span = (ve - vs).max(0.0);
    if span <= 0.0 {
        return Vec::new();
    }

    let mut v_pts: Vec<f64> = v_packets.iter().filter_map(|p| p.pts_time).collect();
    v_pts.sort_by(f64::total_cmp);

    let a_step = audio
        .and_then(|a| a.sample_rate)
        .map(|sr| 1024.0 / sr as f64)
        .unwrap_or(0.021333);
    let mut a_pts: Vec<(f64, f64)> = a_packets
        .iter()
        .filter(|p| !p.flags.contains('D'))
        .filter_map(|p| {
            let pts = p.pts_time?;
            let dur = p
                .duration_time
                .filter(|d| *d > 0.0 && *d < 5.0)
                .unwrap_or(a_step);
            Some((pts, dur))
        })
        .collect();
    a_pts.sort_by(|x, y| x.0.total_cmp(&y.0));

    let fractions: [(&str, f64); 5] = [
        ("Beginning (0%)", 0.0),
        ("25%", 0.25),
        ("50%", 0.50),
        ("75%", 0.75),
        ("End (100%)", 1.0),
    ];

    let mut rows = Vec::with_capacity(5);
    for (label, frac) in fractions {
        let target = vs + span * frac;
        let nearest_v = nearest_time(&v_pts, target);
        let nearest_a = nearest_pair_time(&a_pts, target);
        let av_offset = match (nearest_v, nearest_a) {
            (Some(vp), Some(ap)) => Some(ap - vp),
            _ => None,
        };

        let video_frames_covered = v_pts.partition_point(|&t| t <= target + 0.0005);
        let elapsed = (target - vs).max(0.0);
        let video_expected_frames = v.nominal_fps.map(|fps| elapsed * fps);

        let audio_duration_covered: f64 = a_pts
            .iter()
            .take_while(|(t, _)| *t <= target + 0.0005)
            .map(|(_, d)| *d)
            .sum();
        let audio_start = audio.and_then(|a| a.effective_start).unwrap_or(vs);
        let audio_expected = (target - audio_start).max(0.0);
        let audio_coverage_diff = audio_duration_covered - audio_expected;

        rows.push(CheckpointRow {
            label,
            target_time: target,
            video_pts: nearest_v,
            audio_pts: nearest_a,
            av_offset,
            video_frames_covered,
            video_expected_frames,
            audio_duration_covered,
            audio_coverage_diff,
        });
    }
    rows
}

fn nearest_time(sorted: &[f64], target: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = sorted.partition_point(|&x| x < target);
    if idx == 0 {
        Some(sorted[0])
    } else if idx >= sorted.len() {
        Some(sorted[sorted.len() - 1])
    } else {
        let lo = sorted[idx - 1];
        let hi = sorted[idx];
        Some(if (target - lo).abs() <= (hi - target).abs() {
            lo
        } else {
            hi
        })
    }
}

fn nearest_pair_time(sorted: &[(f64, f64)], target: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let idx = sorted.partition_point(|&(x, _)| x < target);
    if idx == 0 {
        Some(sorted[0].0)
    } else if idx >= sorted.len() {
        Some(sorted[sorted.len() - 1].0)
    } else {
        let lo = sorted[idx - 1].0;
        let hi = sorted[idx].0;
        Some(if (target - lo).abs() <= (hi - target).abs() {
            lo
        } else {
            hi
        })
    }
}

pub fn build_timestamp_analysis_json(
    input: &MediaAnalysis,
    output: Option<&MediaAnalysis>,
) -> Value {
    json!({
        "sign_convention": {
            "av_offset": "audio_time - video_time (positive = audio later than video; negative = audio earlier than video)",
            "final_av_boundary_diff": "audio_effective_end - video_effective_end (negative = audio ends before video)",
            "effective_duration_diff_v_minus_a": "video_effective_duration - audio_effective_duration"
        },
        "disclaimer": "Timestamp alignment, frame coverage, and audio sample coverage cannot prove semantic lip synchronization (e.g. spoken audio matching mouth movement).",
        "input": media_to_json(input),
        "output": output.map(media_to_json),
        "comparison": output.map(|out| {
            let src_diff = input.effective_duration_diff_v_minus_a;
            let out_diff = out.effective_duration_diff_v_minus_a;
            let source_already_had_diff = match (src_diff, out_diff) {
                (Some(s), Some(o)) => s.abs() > 0.15 && (s - o).abs() < 0.15,
                _ => false,
            };
            json!({
                "source_v_minus_a_secs": src_diff,
                "output_v_minus_a_secs": out_diff,
                "delta_introduced_secs": match (src_diff, out_diff) {
                    (Some(s), Some(o)) => Some(o - s),
                    _ => None,
                },
                "source_already_contained_duration_difference": source_already_had_diff
            })
        })
    })
}

fn media_to_json(m: &MediaAnalysis) -> Value {
    json!({
        "path": m.path,
        "format_name": m.format_name,
        "container_start_time": m.container_start_time,
        "container_duration": m.container_duration,
        "initial_av_offset": m.initial_av_offset,
        "final_av_boundary_diff": m.final_av_boundary_diff,
        "effective_duration_diff_v_minus_a": m.effective_duration_diff_v_minus_a,
        "av_sync_stats": m.av_sync_stats.as_ref().map(|s| json!({
            "sample_count": s.sample_count,
            "mean_ms": s.mean_ms,
            "min_ms": s.min_ms,
            "max_ms": s.max_ms,
            "std_ms": s.std_ms,
            "exceed_45ms_count": s.exceed_45ms_count,
        })),
        "transport_scan": m.transport_scan.as_ref().map(|t| json!({
            "packet_size": t.packet_size,
            "total_packets": t.total_packets,
            "tei_error_packets": t.tei_error_packets,
            "cc_error_events": t.cc_error_events,
            "estimated_missing_ts_packets": t.estimated_missing_ts_packets,
            "pcr_count": t.pcr_count,
            "pcr_discontinuity_flags": t.pcr_discontinuity_flags,
            "pcr_jump_events": t.pcr_jump_events,
            "pcr_wraparound_events": t.pcr_wraparound_events,
        })),
        "decoded_audio": m.decoded_audio.as_ref().map(|d| json!({
            "decoded_frame_count": d.decoded_frame_count,
            "total_pcm_samples": d.total_pcm_samples,
            "sample_rate": d.sample_rate,
            "decoded_duration_secs": d.decoded_duration_secs,
        })),
        "mp4_sample_tables": m.mp4_sample_tables.iter().map(|t| json!({
            "track_index": t.track_index,
            "stsz_sample_count": t.stsz_sample_count,
            "stco_chunk_count": t.stco_chunk_count,
            "stsc_entry_count": t.stsc_entry_count,
            "stsc_computed_samples": t.stsc_computed_samples,
            "stts_total_samples": t.stts_total_samples,
            "ctts_total_samples": t.ctts_total_samples,
            "sample_count_mismatch": match (t.stsc_computed_samples, t.stsz_sample_count) {
                (Some(sc), Some(sz)) => Some(sc != sz as u64),
                _ => None,
            },
            "elst_entries": t.elst_entries,
            "mdhd_timescale": t.mdhd_timescale,
            "mdhd_duration": t.mdhd_duration,
        })).collect::<Vec<_>>(),
        "demuxer_mitigation": m.demuxer_mitigation,
        "video": m.video.as_ref().map(stream_to_json),
        "audio": m.audio.as_ref().map(stream_to_json),
        "checkpoints": m.checkpoints.iter().map(|c| json!({
            "label": c.label,
            "target_time": c.target_time,
            "video_pts": c.video_pts,
            "audio_pts": c.audio_pts,
            "av_offset": c.av_offset,
            "video_frames_covered": c.video_frames_covered,
            "video_expected_frames": c.video_expected_frames,
            "audio_duration_covered": c.audio_duration_covered,
            "audio_coverage_diff": c.audio_coverage_diff,
        })).collect::<Vec<_>>()
    })
}

fn stream_to_json(s: &StreamTimeline) -> Value {
    json!({
        "stream_index": s.stream_index,
        "codec_name": s.codec_name,
        "time_base": s.time_base,
        "container_start_time": s.container_start_time,
        "container_duration": s.container_duration,
        "width": s.width,
        "height": s.height,
        "r_frame_rate": s.r_frame_rate,
        "avg_frame_rate": s.avg_frame_rate,
        "nominal_fps": s.nominal_fps,
        "sample_rate": s.sample_rate,
        "channels": s.channels,
        "channel_layout": s.channel_layout,
        "initial_padding": s.initial_padding,
        "packet_count": s.packet_count,
        "missing_pts_count": s.missing_pts_count,
        "missing_dts_count": s.missing_dts_count,
        "corrupt_packet_count": s.corrupt_packet_count,
        "discard_packet_count": s.discard_packet_count,
        "total_skip_samples": s.total_skip_samples,
        "total_discard_padding": s.total_discard_padding,
        "dts_monotonic": s.dts_monotonic,
        "dts_non_monotonic_count": s.dts_non_monotonic_count,
        "bframe_pts_reorder_count": s.bframe_pts_reorder_count,
        "discontinuity_count": s.discontinuity_count,
        "wraparound_detected": s.wraparound_detected,
        "first_pts_time": s.first_pts_time,
        "last_pts_time": s.last_pts_time,
        "last_pts_plus_dur": s.last_pts_plus_dur,
        "effective_start": s.effective_start,
        "effective_end": s.effective_end,
        "effective_duration": s.effective_duration,
        "total_packet_duration_sum": s.total_packet_duration_sum,
        "median_pts_delta_secs": s.median_pts_delta_secs,
        "estimated_missing_intervals_count": s.estimated_missing_intervals_count,
        "estimated_missing_duration_secs": s.estimated_missing_duration_secs,
    })
}

pub fn format_sync_report(input: &MediaAnalysis, output: Option<&MediaAnalysis>) -> String {
    let mut r = String::new();
    r.push_str("============================================================\n");
    r.push_str("TS REBUILD — DETAILED A/V SYNCHRONIZATION REPORT\n");
    r.push_str("============================================================\n\n");
    r.push_str("SIGN CONVENTION:\n");
    r.push_str("  - Initial A/V offset        = Audio_start - Video_start\n");
    r.push_str(
        "    (+ positive: audio starts LATER than video; - negative: audio starts EARLIER)\n",
    );
    r.push_str("  - Final A/V boundary diff   = Audio_end - Video_end\n");
    r.push_str("    (+ positive: audio ends LATER than video; - negative: audio ends EARLIER)\n");
    r.push_str("  - Checkpoint A/V offset     = Nearest_Audio_PTS - Nearest_Video_PTS\n");
    r.push_str(
        "  - Effective duration diff   = Video_effective_duration - Audio_effective_duration\n\n",
    );
    r.push_str("NOTE: Presentation timestamp alignment, frame coverage, and audio sample\n");
    r.push_str("coverage verify timeline integrity only; they cannot prove semantic lip sync.\n\n");

    append_media_section(&mut r, "SOURCE FILE TIMELINE ANALYSIS", input);

    if let Some(out) = output {
        r.push('\n');
        append_media_section(&mut r, "OUTPUT MP4 TIMELINE ANALYSIS", out);

        r.push_str("\n------------------------------------------------------------\n");
        r.push_str("SOURCE vs OUTPUT COMPARISON\n");
        r.push_str("------------------------------------------------------------\n");
        let src_d = input.effective_duration_diff_v_minus_a;
        let out_d = out.effective_duration_diff_v_minus_a;
        r.push_str(&format!(
            "Source (V - A) effective duration diff: {}\n",
            fmt_opt_s(src_d)
        ));
        r.push_str(&format!(
            "Output (V - A) effective duration diff: {}\n",
            fmt_opt_s(out_d)
        ));
        if let (Some(sd), Some(od)) = (src_d, out_d) {
            r.push_str(&format!(
                "Change introduced during conversion:    {:+.6} s\n",
                od - sd
            ));
            if sd.abs() > 0.15 && (sd - od).abs() < 0.15 {
                r.push_str(
                    "Assessment: The source recording ALREADY contained this duration difference\n",
                );
                r.push_str("            (e.g. audio ending earlier/later than video or initial boundary offset).\n");
            } else if (od - sd).abs() >= 0.15 {
                r.push_str(
                    "Assessment: The conversion pipeline CHANGED the A/V duration difference.\n",
                );
                r.push_str("            Inspect ffmpeg_stderr.log and checkpoints above for gaps/resampling.\n");
            } else {
                r.push_str("Assessment: Source and output A/V timelines are closely aligned.\n");
            }
        }
    }

    r
}

fn append_media_section(r: &mut String, title: &str, m: &MediaAnalysis) {
    r.push_str("------------------------------------------------------------\n");
    r.push_str(title);
    r.push_str("\n------------------------------------------------------------\n");
    r.push_str(&format!("File: {}\n", m.path));
    r.push_str(&format!(
        "Container: {} | start_time: {} | duration: {}\n\n",
        m.format_name,
        fmt_opt_s(m.container_start_time),
        fmt_opt_s(m.container_duration)
    ));

    let v = m.video.as_ref();
    let a = m.audio.as_ref();

    r.push_str(&format!(
        "Video presentation start: {}\n",
        fmt_opt_s(v.and_then(|s| s.effective_start))
    ));
    r.push_str(&format!(
        "Video presentation end:   {}\n\n",
        fmt_opt_s(v.and_then(|s| s.effective_end))
    ));

    r.push_str(&format!(
        "Audio presentation start: {}\n",
        fmt_opt_s(a.and_then(|s| s.effective_start))
    ));
    r.push_str(&format!(
        "Audio presentation end:   {}\n\n",
        fmt_opt_s(a.and_then(|s| s.effective_end))
    ));

    r.push_str(&format!(
        "Initial A/V offset:            {}\n",
        fmt_signed_s(m.initial_av_offset)
    ));
    r.push_str(&format!(
        "Final A/V boundary difference: {}\n\n",
        fmt_signed_s(m.final_av_boundary_diff)
    ));

    r.push_str(&format!(
        "Video effective duration: {}\n",
        fmt_opt_s(v.and_then(|s| s.effective_duration))
    ));
    r.push_str(&format!(
        "Audio effective duration: {}\n\n",
        fmt_opt_s(a.and_then(|s| s.effective_duration))
    ));

    r.push_str(&format!(
        "Missing video timestamps: PTS={}, DTS={}\n",
        v.map(|s| s.missing_pts_count).unwrap_or(0),
        v.map(|s| s.missing_dts_count).unwrap_or(0)
    ));
    r.push_str(&format!(
        "Missing audio timestamps: PTS={}, DTS={}\n\n",
        a.map(|s| s.missing_pts_count).unwrap_or(0),
        a.map(|s| s.missing_dts_count).unwrap_or(0)
    ));

    r.push_str(&format!(
        "Video discontinuities: {} (DTS monotonic: {}, B-frame PTS reorders: {}, corrupt: {}, wraparound: {})\n",
        v.map(|s| s.discontinuity_count).unwrap_or(0),
        v.map(|s| s.dts_monotonic).unwrap_or(true),
        v.map(|s| s.bframe_pts_reorder_count).unwrap_or(0),
        v.map(|s| s.corrupt_packet_count).unwrap_or(0),
        v.map(|s| s.wraparound_detected).unwrap_or(false),
    ));
    r.push_str(&format!(
        "Audio discontinuities: {} (DTS monotonic: {}, corrupt: {}, discard pkts: {}, skip_samples: {}, discard_padding: {}, wraparound: {})\n\n",
        a.map(|s| s.discontinuity_count).unwrap_or(0),
        a.map(|s| s.dts_monotonic).unwrap_or(true),
        a.map(|s| s.corrupt_packet_count).unwrap_or(0),
        a.map(|s| s.discard_packet_count).unwrap_or(0),
        a.map(|s| s.total_skip_samples).unwrap_or(0),
        a.map(|s| s.total_discard_padding).unwrap_or(0),
        a.map(|s| s.wraparound_detected).unwrap_or(false),
    ));

    r.push_str(&format!(
        "Estimated missing audio intervals: {} (total ~{:.3} s)\n",
        a.map(|s| s.estimated_missing_intervals_count).unwrap_or(0),
        a.map(|s| s.estimated_missing_duration_secs).unwrap_or(0.0),
    ));
    r.push_str(&format!(
        "Estimated missing video intervals: {} (total ~{:.3} s)\n",
        v.map(|s| s.estimated_missing_intervals_count).unwrap_or(0),
        v.map(|s| s.estimated_missing_duration_secs).unwrap_or(0.0),
    ));

    if let Some(ts) = &m.transport_scan {
        r.push_str(&format!(
            "\nMPEG-TS Transport Scan ({}-byte packets): total={}, TEI_errors={}, CC_errors={} (~{} missing TS pkts), PCRs={}, PCR_discont_flags={}, PCR_jumps(>1s)={}, PCR_wraparounds={}\n",
            ts.packet_size,
            ts.total_packets,
            ts.tei_error_packets,
            ts.cc_error_events,
            ts.estimated_missing_ts_packets,
            ts.pcr_count,
            ts.pcr_discontinuity_flags,
            ts.pcr_jump_events,
            ts.pcr_wraparound_events,
        ));
    }

    if let Some(st) = &m.av_sync_stats {
        r.push_str(&format!(
            "Per-Frame A/V PTS Offset Stats (n={}): mean={:+.2} ms, min={:+.2} ms, max={:+.2} ms, std={:.2} ms, >45ms_count={}\n",
            st.sample_count, st.mean_ms, st.min_ms, st.max_ms, st.std_ms, st.exceed_45ms_count,
        ));
    }

    if let Some(da) = &m.decoded_audio {
        r.push_str(&format!(
            "Decoded Audio PCM Coverage: frames={}, total_pcm_samples={}, sample_rate={} Hz, decoded_duration={}\n",
            da.decoded_frame_count,
            da.total_pcm_samples,
            da.sample_rate.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
            fmt_opt_s(da.decoded_duration_secs),
        ));
    }
    if !m.mp4_sample_tables.is_empty() {
        r.push_str("\nMP4 Sample Table Inspection (moov/trak):\n");
        for t in &m.mp4_sample_tables {
            let mismatch = match (t.stsc_computed_samples, t.stsz_sample_count) {
                (Some(sc), Some(sz)) if sc != sz as u64 => {
                    format!(" [MISMATCH: stsc_sum={sc} != stsz={sz}]")
                }
                _ => String::new(),
            };
            r.push_str(&format!(
                "  Track {}: stsz={}, stts={:?}, ctts={:?}, stco_chunks={:?}, stsc_entries={:?}, stsc_sum={:?}, elst={:?}{}\n",
                t.track_index,
                t.stsz_sample_count.map(|x| x.to_string()).unwrap_or_else(|| "?".into()),
                t.stts_total_samples,
                t.ctts_total_samples,
                t.stco_chunk_count,
                t.stsc_entry_count,
                t.stsc_computed_samples,
                t.elst_entries,
                mismatch,
            ));
        }
    }
    if let Some(dm) = &m.demuxer_mitigation {
        r.push_str(&format!("Demuxer Evidence & Recovery: {dm}\n"));
    }

    if !m.checkpoints.is_empty() {
        r.push_str("\nCheckpoints (Presentation Timeline & Coverage):\n");
        r.push_str(&format!(
            "{:<16} {:>10} {:>10} {:>10} {:>10} {:>12} {:>12}\n",
            "Checkpoint", "Target(s)", "V_PTS(s)", "A_PTS(s)", "A-V(s)", "V_Frames", "A_CovDiff(s)"
        ));
        for c in &m.checkpoints {
            r.push_str(&format!(
                "{:<16} {:>10.3} {:>10} {:>10} {:>10} {:>12} {:>+12.3}\n",
                c.label,
                c.target_time,
                c.video_pts
                    .map(|x| format!("{x:.3}"))
                    .unwrap_or_else(|| "—".into()),
                c.audio_pts
                    .map(|x| format!("{x:.3}"))
                    .unwrap_or_else(|| "—".into()),
                c.av_offset
                    .map(|x| format!("{x:+.3}"))
                    .unwrap_or_else(|| "—".into()),
                format!(
                    "{}/{}",
                    c.video_frames_covered,
                    c.video_expected_frames
                        .map(|f| format!("{:.0}", f))
                        .unwrap_or_else(|| "?".into())
                ),
                c.audio_coverage_diff
            ));
        }
    }
}

pub fn format_summary(
    job: &Job,
    diag_dir: &Path,
    input: &MediaAnalysis,
    output: Option<&MediaAnalysis>,
    status_line: &str,
    warning: Option<&str>,
) -> String {
    let mut s = String::new();
    s.push_str("TS Rebuild — Conversion Diagnostic Summary\n");
    s.push_str("==========================================\n\n");
    s.push_str(&format!("Status:          {status_line}\n"));
    s.push_str(&format!("Diagnostic dir:  {}\n", diag_dir.display()));
    s.push_str(&format!("Input:           {}\n", job.input.display()));
    s.push_str(&format!("Output:          {}\n", job.output.display()));
    s.push_str(&format!("Encoder:         {}\n", job.encoder.label()));
    s.push_str(&format!("Quality (CQ/CRF):{}\n", job.quality));
    s.push_str(&format!("Target FPS:      {}\n", job.fps));
    s.push_str(&format!("Playback speed:  {:.2}x\n", job.speed));
    s.push_str(&format!("Audio sync:      {}\n", job.audio_sync));
    s.push_str(&format!("Preserve pitch:  {}\n\n", job.preserve_pitch));

    s.push_str(&format!(
        "Source effective duration: V={}, A={}, diff(V-A)={}\n",
        fmt_opt_s(input.video.as_ref().and_then(|v| v.effective_duration)),
        fmt_opt_s(input.audio.as_ref().and_then(|a| a.effective_duration)),
        fmt_opt_s(input.effective_duration_diff_v_minus_a),
    ));
    if let Some(out) = output {
        s.push_str(&format!(
            "Output effective duration: V={}, A={}, diff(V-A)={}\n",
            fmt_opt_s(out.video.as_ref().and_then(|v| v.effective_duration)),
            fmt_opt_s(out.audio.as_ref().and_then(|a| a.effective_duration)),
            fmt_opt_s(out.effective_duration_diff_v_minus_a),
        ));
        if let Some(d) = out.container_duration {
            s.push_str(&format!(
                "Output container duration: {} ({d:.6} s)\n",
                format_clock(d)
            ));
        }
    }
    if let Some(w) = warning {
        s.push_str(&format!("\nValidation warning: {w}\n"));
    }
    s.push_str("\nGenerated diagnostic files:\n");
    for name in [
        "summary.txt",
        "ffmpeg_command.txt",
        "ffmpeg_version.txt",
        "ffmpeg_stderr.log",
        "input_metadata.json",
        "output_metadata.json",
        "input_packets.csv",
        "output_packets.csv",
        "timestamp_analysis.json",
        "sync_report.txt",
    ] {
        s.push_str(&format!("  - {name}\n"));
    }
    s
}

#[allow(clippy::too_many_arguments)]
pub fn build_consolidated_diagnostics_report(
    input_path: Option<&Path>,
    output_path: Option<&Path>,
    input_format: Option<&str>,
    settings_summary: &str,
    status: &str,
    source_summary: Option<&str>,
    ffmpeg_command: Option<&str>,
    ffmpeg_version: Option<&str>,
    filter_graph: Option<&str>,
    raw_src_v_dur: Option<&str>,
    raw_src_a_dur: Option<&str>,
    parsed_src_v_dur: Option<f64>,
    parsed_src_a_dur: Option<f64>,
    raw_out_v_dur: Option<&str>,
    raw_out_a_dur: Option<&str>,
    parsed_out_v_dur: Option<f64>,
    parsed_out_a_dur: Option<f64>,
    demuxer_mitigation: Option<&str>,
    verification: Option<&VerificationResults>,
    completion_summary: Option<&str>,
    warning: Option<&str>,
    error_message: Option<&str>,
    diag_dir: Option<&Path>,
    full_log_path: Option<&Path>,
) -> String {
    let mut out = String::new();
    out.push_str("============================================================\n");
    out.push_str("TS REBUILD — CONSOLIDATED DIAGNOSTIC REPORT\n");
    out.push_str("============================================================\n\n");
    out.push_str(&format!("Status:        {status}\n"));
    out.push_str(&format!(
        "Input Path:    {}\n",
        input_path
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "None".into())
    ));
    out.push_str(&format!(
        "Input Format:  {}\n",
        input_format.unwrap_or("Unavailable (run a conversion first)")
    ));
    out.push_str(&format!(
        "Output Path:   {}\n",
        output_path
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "None".into())
    ));
    out.push_str(&format!("Settings:      {settings_summary}\n"));
    if let Some(dm) = demuxer_mitigation {
        out.push_str(&format!("Demuxer Fix:   {dm}\n"));
    }
    if let Some(cs) = completion_summary {
        out.push_str(&format!("Result:        {cs}\n"));
    }
    if let Some(w) = warning {
        out.push_str(&format!("Validation Warning: {w}\n"));
    }
    if let Some(e) = error_message {
        out.push_str(&format!("Error:         {e}\n"));
    }

    if let Some(v) = verification {
        out.push_str("\n--- SEPARATE VALIDATION RESULTS ---\n");
        out.push_str(&format!(
            "Source container integrity:  {}\n",
            v.source_container_integrity
        ));
        out.push_str(&format!(
            "Source packet accessibility: {}\n",
            v.source_packet_accessibility
        ));
        out.push_str(&format!(
            "Output container integrity:  {}\n",
            v.output_container_integrity
        ));
        out.push_str(&format!(
            "Output decoding integrity:   {}\n",
            v.output_decoding_integrity
        ));
        out.push_str(&format!(
            "Output timestamp alignment:  {}\n",
            v.output_timestamp_alignment
        ));
        if let Some(rep) = &v.decode_report {
            out.push_str(&format!(
                "Output decode pass details:  exit_code={:?}, wrong_sample_count={}, decoded_v_frames={:?}/{:?}, decoded_a_frames={:?}, decoded_pcm_samples={:?}\n",
                rep.exit_code,
                rep.has_wrong_sample_count,
                rep.decoded_video_frames,
                rep.declared_video_frames,
                rep.decoded_audio_frames,
                rep.decoded_pcm_samples,
            ));
            if !rep.raw_stderr.trim().is_empty() {
                out.push_str("Output decode stderr:\n");
                out.push_str(rep.raw_stderr.trim());
                out.push('\n');
            }
        }
    }

    out.push_str("\n--- RAW vs PARSED DURATION PRECISION ---\n");
    out.push_str(&format!(
        "Source Video Duration: raw={:?} -> parsed={}\n",
        raw_src_v_dur.unwrap_or("Unavailable"),
        fmt_opt_s(parsed_src_v_dur)
    ));
    out.push_str(&format!(
        "Source Audio Duration: raw={:?} -> parsed={}\n",
        raw_src_a_dur.unwrap_or("Unavailable"),
        fmt_opt_s(parsed_src_a_dur)
    ));
    out.push_str(&format!(
        "Output Video Duration: raw={:?} -> parsed={}\n",
        raw_out_v_dur.unwrap_or("Unavailable"),
        fmt_opt_s(parsed_out_v_dur)
    ));
    out.push_str(&format!(
        "Output Audio Duration: raw={:?} -> parsed={}\n",
        raw_out_a_dur.unwrap_or("Unavailable"),
        fmt_opt_s(parsed_out_a_dur)
    ));

    out.push_str("\n--- DIAGNOSTIC FILE LOCATIONS ---\n");
    out.push_str(&format!(
        "Diagnostics Directory: {}\n",
        diag_dir
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Unavailable (Detailed Sync Diagnostics was disabled)".into())
    ));
    out.push_str(&format!(
        "Complete FFmpeg Log:   {}\n",
        full_log_path
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "Unavailable".into())
    ));

    out.push_str("\n--- FFMPEG VERSION ---\n");
    if let Some(ver) = ffmpeg_version {
        out.push_str(ver.trim());
        out.push('\n');
    } else if let Some(d) = diag_dir {
        out.push_str(
            &fs::read_to_string(d.join("ffmpeg_version.txt"))
                .unwrap_or_else(|_| "Unavailable".into()),
        );
    } else {
        out.push_str("Unavailable (run a conversion first)\n");
    }

    out.push_str("\n--- EXACT EXECUTED FFMPEG COMMAND ---\n");
    if let Some(cmd) = ffmpeg_command {
        out.push_str(cmd.trim());
        out.push('\n');
    } else if let Some(d) = diag_dir {
        out.push_str(
            &fs::read_to_string(d.join("ffmpeg_command.txt"))
                .unwrap_or_else(|_| "Unavailable".into()),
        );
    } else {
        out.push_str("Unavailable (run a conversion first)\n");
    }

    out.push_str("\n--- COMPLETE FILTER GRAPH ---\n");
    if let Some(fg) = filter_graph {
        out.push_str(fg.trim());
        out.push('\n');
    } else {
        out.push_str("Unavailable (run a conversion first)\n");
    }

    out.push_str("\n--- INPUT FILE METADATA ---\n");
    if let Some(d) = diag_dir {
        out.push_str(
            &fs::read_to_string(d.join("input_metadata.json"))
                .unwrap_or_else(|_| source_summary.unwrap_or("Unavailable").to_owned()),
        );
        out.push('\n');
    } else {
        out.push_str(source_summary.unwrap_or("Unavailable"));
        out.push('\n');
    }

    out.push_str("\n--- OUTPUT FILE METADATA ---\n");
    if let Some(d) = diag_dir {
        out.push_str(
            &fs::read_to_string(d.join("output_metadata.json"))
                .unwrap_or_else(|_| completion_summary.unwrap_or("Unavailable").to_owned()),
        );
        out.push('\n');
    } else {
        out.push_str(completion_summary.unwrap_or("Unavailable"));
        out.push('\n');
    }

    out.push_str("\n--- TIMING, DURATION & DISCONTINUITY ANALYSIS ---\n");
    if let Some(d) = diag_dir {
        if let Ok(report) = fs::read_to_string(d.join("sync_report.txt")) {
            out.push_str(&report);
        } else {
            out.push_str("Unavailable (sync_report.txt not generated)\n");
        }
        if let Ok(ts_raw) = fs::read_to_string(d.join("timestamp_analysis.json")) {
            if let Ok(v) = serde_json::from_str::<Value>(&ts_raw) {
                if v.get("comparison").is_some_and(|c| !c.is_null()) {
                    out.push_str("\n--- ROOT-CAUSE CLASSIFICATION (JSON COMPARISON) ---\n");
                    out.push_str(
                        &serde_json::to_string_pretty(&v["comparison"]).unwrap_or_default(),
                    );
                    out.push('\n');
                }
            }
        }
    } else {
        out.push_str(
            "Unavailable (Enable 'Detailed Sync Diagnostics' for packet-level A/V timeline analysis)\n",
        );
    }

    let raw_log = full_log_path
        .and_then(|p| fs::read_to_string(p).ok())
        .or_else(|| diag_dir.and_then(|d| fs::read_to_string(d.join("ffmpeg_stderr.log")).ok()))
        .unwrap_or_default();

    let mut resample_lines = Vec::new();
    let mut frame_drop_lines = Vec::new();
    let mut warn_err_lines = Vec::new();
    for line in raw_log.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("aresample") || lower.contains("async") || lower.contains("compensat") {
            resample_lines.push(line);
        }
        if lower.contains("drop") || lower.contains("dup") || lower.contains("more than") {
            frame_drop_lines.push(line);
        }
        if lower.contains("error")
            || lower.contains("warning")
            || lower.contains("discontinuity")
            || lower.contains("corrupt")
            || lower.contains("invalid")
            || lower.contains("failed")
        {
            warn_err_lines.push(line);
        }
    }

    out.push_str("\n--- AUDIO RESAMPLING DIAGNOSTICS ---\n");
    if resample_lines.is_empty() {
        out.push_str("None logged in FFmpeg stderr\n");
    } else {
        for l in resample_lines.iter().take(50) {
            out.push_str(l);
            out.push('\n');
        }
    }

    out.push_str("\n--- DROPPED / DUPLICATED FRAMES ---\n");
    if frame_drop_lines.is_empty() {
        out.push_str("None logged in FFmpeg stderr\n");
    } else {
        for l in frame_drop_lines.iter().take(50) {
            out.push_str(l);
            out.push('\n');
        }
    }

    out.push_str("\n--- FFMPEG WARNINGS & ERRORS (EXCERPT) ---\n");
    if warn_err_lines.is_empty() {
        out.push_str("None logged\n");
    } else {
        for l in warn_err_lines.iter().take(80) {
            out.push_str(l);
            out.push('\n');
        }
    }

    out
}

pub fn export_diagnostics_zip(
    diag_dir: Option<&Path>,
    full_log_path: Option<&Path>,
    consolidated_report: &str,
    dest_zip: &Path,
) -> Result<(), String> {
    let temp_stage = env::temp_dir().join(format!(
        "ts-rebuild-zip-stage-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&temp_stage).map_err(|e| format!("Cannot create staging folder: {e}"))?;

    let copy_res = (|| -> Result<(), String> {
        if let Some(dir) = diag_dir {
            if dir.is_dir() {
                for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
                    let entry = entry.map_err(|e| e.to_string())?;
                    let path = entry.path();
                    if path.is_file() {
                        if let Some(name) = path.file_name() {
                            fs::copy(&path, temp_stage.join(name)).map_err(|e| e.to_string())?;
                        }
                    }
                }
            }
        }
        if let Some(log_p) = full_log_path {
            if log_p.is_file() && !temp_stage.join("ffmpeg_stderr.log").exists() {
                let _ = fs::copy(log_p, temp_stage.join("ffmpeg_stderr.log"));
            }
        }
        let _ = fs::write(
            temp_stage.join("consolidated_diagnostics.txt"),
            consolidated_report,
        );

        let src_glob = format!("{}\\*", temp_stage.display());
        let ps_cmd = format!(
            "Compress-Archive -Path '{}' -DestinationPath '{}' -Force",
            src_glob.replace('\'', "''"),
            dest_zip.display().to_string().replace('\'', "''")
        );

        let mut cmd = std::process::Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
            .stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let out = cmd
            .output()
            .map_err(|e| format!("Failed to invoke PowerShell Compress-Archive: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "ZIP export failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(())
    })();

    let _ = fs::remove_dir_all(&temp_stage);
    copy_res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::pipeline::{detect_tools, rebuild, Encoder, WorkerEvent};
    use std::sync::mpsc;

    #[test]
    fn diagnostic_pipeline_generates_all_ten_files_and_detects_source_discrepancy() {
        let tools = detect_tools(None, None);
        let (Some(ffmpeg), Some(ffprobe)) = (tools.ffmpeg, tools.ffprobe) else {
            return;
        };

        let tmp = env::temp_dir().join(format!("ts_rebuild_diag_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let src = tmp.join("sample_040_diff.ts");
        let out = tmp.join("sample_040_diff_rebuild.mp4");

        // Video = 2.40s, Audio = 2.00s (0.40s shorter at end, matching reported V-A=0.40s pattern)
        let status = hidden_command(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x240:rate=30:duration=2.4",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=2.0",
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-c:a",
                "aac",
                "-b:a",
                "128k",
                "-f",
                "mpegts",
            ])
            .arg(&src)
            .status()
            .unwrap();
        assert!(status.success());

        let job = Job {
            input: src,
            output: out,
            encoder: Encoder::Cpu,
            fps: "Auto".into(),
            quality: 22,
            speed: 1.0,
            audio_sync: true,
            preserve_pitch: true,
            detailed_diagnostics: true,
            full_decode_verify: true,
            ffmpeg_path: ffmpeg,
            ffprobe_path: ffprobe,
        };

        let (tx, _rx) = mpsc::channel::<WorkerEvent>();
        let cancel = AtomicBool::new(false);
        let res = rebuild(&job, &tx, &cancel).expect("rebuild should succeed");
        let rep = res
            .verification
            .decode_report
            .as_ref()
            .expect("full decode verification report should be present");
        assert!(rep.success);
        assert!(!rep.has_wrong_sample_count);
        assert!(rep.decoded_video_frames.unwrap_or(0) > 0);
        assert!(rep.decoded_pcm_samples.unwrap_or(0) > 0);
        let dir = res.diagnostics_dir.expect("diagnostics_dir should be set");

        for expected in [
            "summary.txt",
            "ffmpeg_command.txt",
            "ffmpeg_version.txt",
            "ffmpeg_stderr.log",
            "input_metadata.json",
            "output_metadata.json",
            "input_packets.csv",
            "output_packets.csv",
            "timestamp_analysis.json",
            "sync_report.txt",
        ] {
            let p = dir.join(expected);
            assert!(p.is_file(), "Missing diagnostic file: {}", p.display());
            assert!(
                fs::metadata(&p).unwrap().len() > 0,
                "Empty diagnostic file: {expected}"
            );
        }

        let report = fs::read_to_string(dir.join("sync_report.txt")).unwrap();
        assert!(report.contains("ALREADY contained this duration difference"));
        assert!(res
            .warning
            .as_deref()
            .unwrap_or("")
            .contains("Source already had"));

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&tmp);
    }
}

fn parse_f64(v: &Value) -> Option<f64> {
    v.as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| v.as_f64())
        .filter(|x| x.is_finite())
}

fn opt_i64(v: Option<i64>) -> String {
    v.map(|x| x.to_string()).unwrap_or_default()
}

fn opt_f64(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.6}")).unwrap_or_default()
}

fn fmt_opt_s(v: Option<f64>) -> String {
    v.map(|x| format!("{x:.6} s"))
        .unwrap_or_else(|| "N/A".into())
}

fn fmt_signed_s(v: Option<f64>) -> String {
    v.map(|x| format!("{x:+.6} s"))
        .unwrap_or_else(|| "N/A".into())
}
