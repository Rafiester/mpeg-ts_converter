# TS Rebuild

A small native Rust desktop utility for converting **completed local MPEG-TS livestream recordings** into editing-ready MP4. It does not download streams or process an actively growing recording. No webview, Node.js, Python, or backend service. FFmpeg and FFprobe are external executables.

## Windows build

1. Install stable Rust via https://rustup.rs/ and the Microsoft C++ Build Tools (Desktop development with C++), if required by rustup.
2. Extract this project. Open PowerShell in the project folder (where `Cargo.toml` is located).
3. Run `cargo build --release`.
4. Copy `ffmpeg.exe` and `ffprobe.exe` from a recent full FFmpeg build into `target\release\` (or place both on PATH). Use FFmpeg 6+ with `h264_nvenc` and `libx264`; the CPU pipeline was checked with FFmpeg 7.1.5. NVIDIA mode requires a compatible NVIDIA driver and GPU.
5. Launch `target\release\ts-rebuild.exe`.

You can copy the resulting EXE and the two FFmpeg binaries to any folder. The Rust application does not need a Rust installation on the destination PC. FFmpeg binaries are not bundled in this source archive.

## Usage

Choose a `.ts`, `.mts`, or `.m2ts` file. Choose the MP4 destination (an existing file will not be overwritten). Select NVIDIA NVENC or CPU H.264. Default CQ/CRF is 19, default playback speed is 1x, frame rate is Auto. Select 60 or 60000/1001 explicitly if the probe reports the wrong FPS. Click **Rebuild MP4**. Cancel terminates the running process and attempts to remove the temporary MP4; a hard OS crash may leave a `.part.mp4` file. Normal window close during a job cancels first.

## Pipeline

- FFprobe JSON captured from stdout, diagnostic messages from stderr, parsed with `serde_json`.
- FFmpeg decodes and re-encodes the first video and first audio stream, when present. Missing PTS generation and the demuxer's normal MPEG-TS discontinuity correction; no `-copyts` or stream copy.
- CFR `fps` filter with a zero-based timeline. Auto uses a valid nominal `r_frame_rate` first; manually override if incorrect for the source. Original frame dimensions are not intentionally scaled. H.264 8-bit 4:2:0, approximately 1-second GOP, 60 kHz MP4 video timescale, faststart.
- Audio: resampling to 48 kHz with timestamp compensation, AAC 192 kbps stereo. Speed changes use video `setpts` and chained audio `atempo` filters (each stage <= 2x) to preserve pitch. No repeated intermediate encode.
- Live progress from `-progress pipe:1`; duration and percentage are estimates when the input has unreliable timestamps. FFmpeg runs off the UI thread; errors are captured separately.
- Output is first generated as a temporary MP4 and checked using FFprobe for H.264, AAC (when applicable), and positive duration. Only then renamed to the final filename. This check does not prove lip-sync throughout the file.

## Verification and limitations

The exact CPU FFmpeg pipeline was executed against an 8-second synthetic 59.94 fps MPEG-TS sample with audio using FFmpeg 7.1.5. Output video/audio durations: 1x 8.024683/8.021000 s, 2x 4.020683/4.010000 s, 4x 2.002000/2.006000 s. All outputs reported H.264, AAC 48 kHz, and 60000/1001 fps. This is a smoke test of the command, not an end-to-end test of the application.

The Rust GUI was not compiled here because the environment has no Rust toolchain. NVIDIA encoding, Windows UI, cancellation, severely damaged TS files, long-recording audio drift and actual user recordings have not been tested. CapCut's proprietary pipeline is not reproduced. No tool can guarantee recovery of missing source frames/audio or correct all timestamp corruption. Listen and check sync at the beginning, middle, and end of long recordings. Only the first audio track is kept; subtitles, HDR and interlaced content are not specifically handled by this MVP.
