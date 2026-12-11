<p>
  <img src="assets/branding/ts-rebuild-icon.png" alt="TS Rebuild logo" width="64" />
</p>

# TS Rebuild

A lightweight, native Windows desktop application built in Rust (`egui`/`eframe`) for converting and repairing MPEG-TS (`.ts`, `.mts`, `.m2ts`) and `.mp4` recordings into editing-ready Constant Frame Rate (CFR) MP4 files.

## Features

- **Full Re-encode Pipeline**: Rebuilds both video (H.264 `yuv420p`, CFR, 1-second GOP, `120000` timescale, `+faststart`) and audio (AAC stereo, 48 kHz, 192 kbps) using FFmpeg.
- **Hardware Acceleration**: Auto-detects **NVIDIA H.264 NVENC** (Preset P5, VBR CQ) with **CPU `libx264`** (Preset Fast, CRF) fallback.
- **Audio/Video Synchronization**: Preserves relative A/V start offsets, repairs drift/gaps via jitter-aware asynchronous resampling (`aresample`), and supports `1.00×`–`4.00×` playback speeds with optional pitch preservation (`atempo`).
- **Malformed Container Handling**: Automatically detects MOV/MP4 `wrong sample count` index mismatches and applies `-advanced_editlist 0` when measured to recover inaccessible packets.
- **Validation & Diagnostics**: Separates source container integrity, source packet accessibility, output container integrity, optional full output decode verification, and timestamp alignment. Includes **Detailed Sync Diagnostics** (packet CSVs, JSON metadata, MP4/TS structure scans, and `sync_report.txt`) and one-click **Copy Diagnostics** / **Export ZIP**.

## Project Structure

```text
TS-Rebuild/
├── assets/
│   ├── fonts/          # Embedded Poppins Light/Regular/Medium & OFL.txt
│   └── licenses/       # Third-party license notices (GPL-3.0, OFL)
├── docs/
│   └── RESEARCH.md     # MPEG-TS synchronization research notes
├── scripts/
│   └── build_release.ps1
├── src/
│   ├── main.rs         # Entry point & window initialization
│   ├── app.rs          # Application state, lifecycle & GUI layout
│   ├── ui/             # Theme tokens & reusable widgets
│   └── media/          # FFmpeg rebuild pipeline & sync diagnostics
├── Cargo.lock
└── Cargo.toml
```

## Runtime Dependencies & Binary Resolution

TS Rebuild resolves `ffmpeg.exe` and `ffprobe.exe` relative to `ts-rebuild.exe` in the following order:

1. Manually selected executable path inside the app.
2. `<app_dir>\bin\ffmpeg.exe` and `<app_dir>\bin\ffprobe.exe` (recommended portable layout).
3. `<app_dir>\ffmpeg.exe` and `<app_dir>\ffprobe.exe` (flat layout compatibility).
4. System `PATH`.

- **FFmpeg/FFprobe**: The portable distribution uses a static build with no external FFmpeg DLLs.
- **Windows Runtime**: `ts-rebuild.exe` targets Windows x64 and links standard Windows system/UCRT libraries plus `VCRUNTIME140.dll` (Microsoft Visual C++ 2015–2022 Redistributable).

Diagnostic logs are written on demand to `<app_dir>\logs\`, falling back automatically to `%LOCALAPPDATA%\TS Rebuild\logs\` if `<app_dir>` is read-only.

## Building & Packaging (Windows)

Build and check from source:

```powershell
cargo check --locked
cargo build --release --locked
```

Stage `dist/` and generate a versioned portable ZIP + SHA-256 checksum in `releases/`:

```powershell
.\scripts\build_release.ps1
```

See [docs/RESEARCH.md](docs/RESEARCH.md) for upstream MPEG-TS synchronization references and implementation decisions.
