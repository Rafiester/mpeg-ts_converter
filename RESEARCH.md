# MPEG-TS Synchronization Research & Design Notes

This document summarizes findings from inspecting upstream open-source media implementations, FFmpeg internals, and real-world MPEG-TS issue reports, and explains how those findings shaped the TS Rebuild conversion pipeline and Detailed Sync Diagnostics.

All referenced projects were studied for algorithmic understanding only; no third-party source code was copied into TS Rebuild.

---

## 1. Upstream Sources Inspected

| Repository | Inspected Source Files | Key Functions / Algorithms |
| :--- | :--- | :--- |
| **FFmpeg/FFmpeg** | `fftools/ffmpeg_demux.c` (lines 242–365) | `ts_discontinuity_detect()`, `ts_discontinuity_process()`, `ist_dts_update()` |
| **HandBrake/HandBrake** | `libhb/sync.c` (lines 470–655, 875–1170)<br>`libhb/stream.c` (lines 5055–5255) | `alignStream()`, `alignStreams()`, `dejitterVideo()`, `dejitterAudio()`, `fixAudioGap()`, `fixAudioOverlap()`, TS PCR & CC checks in `hb_ts_stream_decode()` |
| **nilaoda/TSCutter.GUI** | `src/TSCutter.Core/TransportStream/Repair/TsTimelineRepairService.cs`<br>`src/TSCutter.FFmpeg/Media/MuxTimestampCorrection.cs` | `BuildAnalysisFromPcrSamples()`, `RepairAsync()`, `GetVirtualTimestampCorrection90k()`, `MuxTimestampCorrection.Correct()` |
| **aciddust/ts2mp4** | `docs/en/DEV_GUIDE.md`<br>`src/mp4_writer.rs` (lines 135–185, 960–1035) | Shared `global_min_pts`, `video_sample_delta()`, MP4 `edts`/`elst` edit-list offset generation, 90 kHz timescale calculations |
| **ganqiuye/StreamPtsAnalyzer** | `src/streampts/diagnostics/av_sync.py`<br>`src/streampts/diagnostics/jump.py` | `_nearest_audio()`, `compute_av_sync()` (`mean_ms`/`min_ms`/`max_ms`/`std_ms`/`exceed_count`), `_median_positive()`, `_detect_jumps_in_segment()` |
| **tsduck/tsduck** | `src/libtsduck/dtv/analysis/tsContinuityAnalyzer.cpp`<br>`src/libtsduck/dtv/timing/tsPCRAnalyzer.cpp` | `ContinuityAnalyzer::MissingPackets()`, `processPacketInternal()` (CC wrap mod 16, ITU-T H.222 duplicate allowance, `discontinuity_indicator`), `PCRAnalyzer::feedPacket()` (PCR jumps > 1 s, `processDiscontinuity()`) |
| **Eyevinn/mp2ts-tools** | `cmd/mp2ts-timeshift/main.go` | 90 kHz PTS/DTS wraparound modulo `2^33` (`8,589,934,592`) and 27 MHz PCR (`300 × offset`) shift test methodology |

### Real-World Issue References Reviewed
- `r/ffmpeg` (`1r48lug`, `1khmf3x`, `14sv8f1`): Community reports of MPEG-TS packet loss, timestamp discontinuities, duration changes after remuxing, and audio drift.
- `kohya-ss/musubi-tuner#1066`: `ValueError: Audio source is materially short / Audio stream is discontinuous` — highlights how real-world `.ts`/video captures commonly end with shorter audio or mid-stream discontinuities.

---

## 2. Findings Applicable to the 0.40 s Discrepancy (`V: 129.40s, A: 129.00s`)

1. **FFmpeg Shared Discontinuity Tracking (`ffmpeg_demux.c`)**:
   - For `AVFMT_TS_DISCONT` inputs (MPEG-TS), `ts_discontinuity_detect()` updates a **shared** `d->ts_offset_discont` applied to all streams whenever `|pkt_dts - next_dts| > dts_delta_threshold` (default `10 s`) or DTS steps backward by `> 100 ms`.
   - A `0.40 s` packet drop or short audio tail does **not** trigger `ts_offset_discont` (by design—shifting all streams for a single-stream dropout would desync the other track).
   - Passing `-fflags +igndts` sets `pkt->dts = AV_NOPTS_VALUE`, which **bypasses `ts_discontinuity_detect()` entirely** (line 326: `pkt->dts != AV_NOPTS_VALUE`).

2. **HandBrake Audio Jitter vs. True Gaps (`libhb/sync.c`)**:
   - `alignStreams()` computes a single shared `first_pts = min(stream_starts)` and pads initial silence/frames on whichever stream starts later.
   - `dejitterAudio()` and `fixAudioGap()` explicitly ignore small timestamp jitter (`< 20 ms`) by trusting sample durations, and only insert silence buffers when a true missing interval exceeds `20 ms` (up to `60 s`).
   - Using `aresample` with FFmpeg's default `min_comp=0.001` (1 ms) risks unnecessary micro-resampling on benign 90 kHz TS quantization jitter.

3. **Fractional Frame Rates & MP4 Timescale (`ts2mp4`, ISO BMFF)**:
   - Using `-video_track_timescale 60000` yields exact integer ticks for `60000/1001` (`1001`) and `30000/1001` (`2002`), but **non-integer** ticks (`2502.5`) for `24000/1001` (`23.976 fps`), causing alternating sample deltas.
   - Using `-video_track_timescale 120000` produces exact integer sample deltas for every supported standard and fractional rate (`24000/1001 → 5005`, `24 → 5000`, `25 → 4800`, `30000/1001 → 4004`, `30 → 4000`, `50 → 2400`, `60000/1001 → 2002`, `60 → 2000`).

4. **AAC Encoder Priming & MP4 Edit Lists**:
   - FFmpeg's AAC encoder adds `1024` priming samples (`21.33 ms` at 48 kHz), encoded as a negative-PTS `AV_PKT_FLAG_DISCARD` (`D`) priming packet with `Skip Samples` side data and an MP4 `elst` edit list, plus trailing `discard_padding` on the final packet. Diagnostic analysis must account for `skip_samples`, `discard` packets, and `discard_padding` to avoid false ~21 ms sync errors.

5. **Distinguishing Source End-of-Stream Boundaries from Conversion Drift (`StreamPtsAnalyzer`, `TSDuck`, `TSCutter`)**:
   - Many livestream `.ts` captures naturally stop audio `0.2–0.5 s` before the final video GOP while remaining aligned throughout the recording. Packet-level A/V offset statistics (`mean`/`min`/`max`/`std` across all video frames) plus transport-layer CC/PCR/TEI scanning reveal immediately whether a `0.40 s` duration gap already existed in the source or was caused by uncompensated packet loss.

---

## 3. Implementation Decisions

1. **Single-Stage CFR (`-vf fps=<rate>:start_time=0` + `-fps_mode passthrough`)**:
   - Removed redundant muxer-level `-fps_mode cfr` so the `fps` filter is the sole authority for constant frame timing anchored to FFmpeg's shared `0.000 s` origin.
2. **Jitter-Aware Asynchronous Audio Resampling**:
   - Updated audio sync filter to `aresample=48000:async=1000:min_comp=0.020:min_hard_comp=0.100:first_pts=0` (applied **before** `atempo` / `asetrate` so gaps and initial offsets are repaired in the original timeline prior to speed scaling).
   - `min_comp=0.020` mirrors HandBrake's 20 ms jitter floor; `min_hard_comp=0.100` inserts silence or trims cleanly on true missing intervals `>= 100 ms`; `first_pts=0` preserves initial A/V offset against FFmpeg's shared container zero-shift.
3. **Exact Fractional MP4 Timescale (`-video_track_timescale 120000`)**:
   - Guarantees uniform integer `stts` sample deltas across `23.976`, `24`, `25`, `29.97`, `30`, `50`, `59.94`, and `60` fps.
4. **Upgraded Detailed Sync Diagnostics (`src/diagnostics.rs`)**:
   - Added a lightweight pure-Rust 188/192-byte MPEG-TS transport scanner (TEI errors, per-PID CC error & missing packet counts per ITU-T H.222, PCR discontinuity flags, PCR jumps `> 1 s`, 33-bit PCR wraparounds).
   - Added full per-frame A/V PTS offset statistics (`mean_ms`, `min_ms`, `max_ms`, `std_ms`, `>45 ms` count) and median-PTS-delta adaptive gap thresholds alongside the 5-point timeline checkpoints.
   - Normal conversion path remains lightweight; expensive scans run only when **Detailed Sync Diagnostics** is checked.

---

## 4. Rejected Approaches & Reasons

- **Independent timestamp resets (`setpts=PTS-STARTPTS` + `asetpts=PTS-STARTPTS`)**: Destroys valid initial A/V offsets (e.g., if audio starts 400 ms after video, shifting audio independently to `0` introduces a permanent 400 ms desync).
- **Community one-liner `-fflags +igndts+discardcorrupt`**: `+igndts` disables FFmpeg's `ts_discontinuity_detect()` and breaks B-frame DTS ordering; `+discardcorrupt` can silently drop partially decodable frames and worsen sync shifts.
- **Unconditional `apad` + `-shortest`**: Masks genuine mid-stream uncompensated audio dropouts by appending silence at the end so `V_dur == A_dur` even when the audio track is out of sync.
- **Lowering `-dts_delta_threshold` below 10 s**: Causes single-stream packet drops (e.g., a 1 s audio dropout) to shift the shared `ts_offset_discont` across both streams.
- **Replacing FFmpeg with a custom TS/MP4 muxer (`ts2mp4` style)**: TS Rebuild requires full video/audio re-encoding, CFR conversion, asynchronous resampling, and tempo scaling; FFmpeg remains the right engine.

---

## 5. Remaining Limitations

- **Original user test file not present in workspace**: Pipeline comparisons were verified against synthetic MPEG-TS fixtures (including a `0.40 s` V/A boundary difference, late audio/video starts, mid-GOP cuts, mid-stream gaps, and `23.976`/`59.94` fps); the user's specific 129.40 s recording still needs to be run with **Detailed Sync Diagnostics** enabled to confirm its exact root cause.
- **Timeline alignment ≠ semantic lip-sync**: Packet/frame timestamp alignment and coverage verify container/stream timing integrity only; they cannot verify that spoken words match lip movement if the upstream broadcaster encoded an already-desynced feed.
- **Single-track scope**: Only the first video stream (`0:v:0`) and first audio stream (`0:a:0`) are rebuilt; multi-track audio, subtitles, interlaced field flags, and HDR tone mapping are outside current scope.
