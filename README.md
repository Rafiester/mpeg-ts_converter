# TS Rebuild

A lightweight, native Windows desktop application built in Rust (`egui`/`eframe`) for converting and repairing MPEG-TS (`.ts`, `.mts`, `.m2ts`) and `.mp4` recordings into editing-ready Constant Frame Rate (CFR) MP4 files.

## Features

- **Full Re-encode Pipeline**: Rebuilds both video (H.264 `yuv420p`, CFR, 1-second GOP, `120000` timescale, `+faststart`) and audio (AAC stereo, 48 kHz, 192 kbps) using FFmpeg.
- **Hardware Acceleration**: Auto-detects **NVIDIA H.264 NVENC** (Preset P5, VBR CQ) with **CPU `libx264`** (Preset Fast, CRF) fallback.
- **Audio/Video Synchronization**: Preserves relative A/V start offsets, repairs drift/gaps via jitter-aware asynchronous resampling (`aresample`), and supports `1.00×`–`4.00×` playback speeds with optional pitch preservation (`atempo`).
- **Malformed Container Handling**: Automatically detects MOV/MP4 `wrong sample count` index mismatches and applies `-advanced_editlist 0` when measured to recover inaccessible packets.
- **Validation & Diagnostics**: Separates source container integrity, source packet accessibility, output container integrity, optional full output decode verification, and timestamp alignment. Includes **Detailed Sync Diagnostics** (packet CSVs, JSON metadata, transport/MP4 table scans, and `sync_report.txt`) and one-click **Copy Diagnostics** / **Export ZIP**.

## Requirements

- **FFmpeg** and **FFprobe** (`ffmpeg.exe`, `ffprobe.exe`) placed in:
  - The same folder as `ts-rebuild.exe`, or
  - A `bin/` subfolder, or
  - System `PATH` (or selected manually in the app).

## Building from Source (Windows)

```powershell
cargo build --release
```

The compiled executable will be at `target\release\ts-rebuild.exe`. Copy `ffmpeg.exe` and `ffprobe.exe` alongside it for a portable distribution.
