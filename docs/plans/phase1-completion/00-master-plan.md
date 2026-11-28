# Tapeit — Phase 1 Completion Plan (Cross-Platform)

**Date:** 2026-11-28
**Scope:** Finish Phase 1 so that Tapeit records screen + mic + system audio reliably on **Windows, macOS and Linux**, stops cleanly, and ships as an installable bundle on all three. No Phase 2 features (webcam, annotations).

## Why

Recording works on Windows, but:
- The Stop hang fix (PR #1, `98edb2b`) has not been verified in a running app.
- Video timing assumes constant FPS while capture is variable-rate, so videos play fast and `-shortest` cuts audio short.
- Mic and system audio are mixed sample-by-sample even when their sample rates and channel counts differ (garbled audio).
- All audio is kept in RAM for the whole recording.
- **Linux is broken:** scap's PipeWire engine emits `BGRx/RGBx/xBGR/RGB` frames, but `recorder.rs:223` accepts only `Frame::BGRA`.
- **System audio is Windows-only:** scap 0.0.8 has no audio; on macOS/Linux `build_system_audio_stream` just records the mic a second time (`audio/capture.rs:228-232`).
- UI state bugs: the window gets stuck on "encoding" when an error happens, the main window shows "idle" while encoding is still running, and resume resets the timer.
- There is no CI, FFmpeg is not found when it isn't on PATH (e.g. macOS GUI apps don't see Homebrew), and the macOS usage descriptions in Info.plist are missing.

## Architecture (target)

```
                 ┌──────────── tapeit-reader thread ────────────┐
 scap Capturer ─▶│ get_next_frame() → RawFrame{fmt,w,h,stride,ts}│
                 └───────────────┬──────────────────────────────┘
                                 │ sync_channel(8)
                 ┌───────────────▼──────── tapeit-capture ───────┐
                 │ FramePacer (wall clock − paused time)         │
                 │   dup/drop → exactly fps frames per second    │
                 │ StreamingEncoder (ffmpeg -pix_fmt <fmt>)      │──▶ video.tmp.mp4
                 └───────────────────────────────────────────────┘
 ┌──────── tapeit-audio thread ─────────┐
 │ Mic: cpal input (any SampleFormat)   │──▶ WavStreamWriter ─▶ mic.tmp.wav  (native rate/ch)
 │ System: SystemAudioSource trait      │──▶ WavStreamWriter ─▶ sys.tmp.wav  (native rate/ch)
 │   win: cpal WASAPI loopback          │     + first_sample_offset (vs video t0)
 │   mac: ScreenCaptureKit audio        │
 │   linux: PulseAudio monitor source   │
 └──────────────────────────────────────┘
                                 │ on stop
                 ┌───────────────▼───────────────────────────────┐
                 │ Muxer: ffmpeg -i video -i sys -i mic          │
                 │  filter: aresample=48000, adelay/atrim per    │
                 │  source offset, amix → aac; -t <video_dur>    │──▶ tapeit_YYYYMMDD_HHMMSS.mp4
                 └───────────────────────────────────────────────┘
       events → frontend: recording-stopped → recording-saved | recording-failed
```

**Key decision:** resampling, channel conversion and mixing move into FFmpeg (`aresample` + `amix`). This removes `mix_and_trim` from Rust and needs no new DSP crate.

## Phases

| # | Phase | Summary | Main files |
|---|-------|---------|-----------|
| 1 | Baseline & CI | Remove the npm `cargo` package, verify the Stop fix by hand, add a GitHub Actions build matrix (win/mac/linux) with `cargo check`/`clippy` plus a frontend build | `package.json`, `.github/workflows/ci.yml` |
| 2 | Video pipeline | Pixel-format abstraction (BGRA/BGRx/RGBx/xBGR/RGB), stride-safe frame bytes, wall-clock CFR pacer that respects pauses, resolution-change guard | `capture/recorder.rs`, new `capture/frame.rs`, new `capture/pacer.rs`, `encoder/video.rs` |
| 3 | Audio core | All cpal sample formats, streaming WAV writer per source (native format), per-source start offset, FFmpeg mux with `aresample`+`amix`, delete `mix_and_trim` and `encode_frames` | `audio/capture.rs`, new `audio/wav.rs`, `encoder/video.rs`, `capture/recorder.rs` |
| 4 | Platform system audio | `SystemAudioSource` trait; Windows WASAPI loopback (existing), macOS ScreenCaptureKit audio, Linux PulseAudio/PipeWire monitor source; capability query for the UI | new `audio/system/{mod,windows,macos,linux}.rs`, `Cargo.toml`, `AudioControls.tsx` |
| 5 | State machine & UI | `recording-failed` event, stay in `encoding` until saved, timer from the backend's elapsed time, Ctrl+Shift+R start/stop toggle, permission/error surfacing | `capture/recorder.rs`, `commands/mod.rs`, `main.rs`, `stores/recorder.ts`, `OverlayPanel.tsx` |
| 6 | Screenshot | Ctrl+Shift+S captures one frame of the selected source and saves a PNG | new `capture/screenshot.rs`, `main.rs`, `commands/mod.rs`, `Cargo.toml` |
| 7 | Packaging & permissions | FFmpeg resolver (sidecar → known paths → PATH), Tauri `externalBin` sidecar, macOS Info.plist/entitlements, Linux deps, CI bundle job | new `utils/ffmpeg.rs`, `tauri.conf.json`, `Info.plist`, `ci.yml` |
| 8 | Docs & test matrix | Update CLAUDE.md/README; manual QA checklist per OS | `CLAUDE.md`, `README.md`, `docs/testing/phase1-qa.md` |

## Session grouping

| Session | Phases | Why together |
|---------|--------|--------------|
| S1 | 1 + 2 | CI catches Linux/mac compile errors from the frame-format work |
| S2 | 3 | Audio rewrite; largest single change |
| S3 | 4 | Platform-specific code that needs the mac/linux CI runners |
| S4 | 5 + 6 | Both touch `main.rs` shortcuts and frontend events |
| S5 | 7 + 8 | Release readiness |

Dependency order: 1 → 2 → 3 → 4; 5 can start after 2; 6 after 2; 7 after 3; 8 last.

## Key files

| File | Status | Role |
|------|--------|------|
| `src-tauri/src/capture/recorder.rs` | modify | Capture/encode thread, state machine, pacer integration, failure events |
| `src-tauri/src/capture/frame.rs` | new | `RawFrame` + `PixelFormat` normalization of `scap::frame::Frame` |
| `src-tauri/src/capture/pacer.rs` | new | `FramePacer`: maps timestamps to CFR frame slots |
| `src-tauri/src/capture/screenshot.rs` | new | One-shot capture → PNG |
| `src-tauri/src/encoder/video.rs` | modify | `StreamingEncoder` takes `PixelFormat`; new `mux` with filter graph; legacy code removed |
| `src-tauri/src/audio/capture.rs` | modify | Mic stream + all sample formats → `WavStreamWriter` |
| `src-tauri/src/audio/wav.rs` | new | Streaming WAV writer (header patched on finalize) |
| `src-tauri/src/audio/system/*.rs` | new | Per-OS system-audio capture |
| `src-tauri/src/utils/ffmpeg.rs` | new | FFmpeg binary resolution |
| `src-tauri/src/commands/mod.rs` | modify | `get_audio_capabilities`, `get_elapsed`, `take_screenshot` |
| `src-tauri/src/main.rs` | modify | Shortcut handlers (toggle, screenshot) |
| `src-tauri/Cargo.toml` | modify | Platform deps (screencapturekit, libpulse-simple-binding, png) |
| `src-tauri/tauri.conf.json` | modify | externalBin, macOS bundle config |
| `src-tauri/Info.plist` | new | macOS usage descriptions |
| `src/stores/recorder.ts` | modify | Event-driven state, failure handling, shortcut start |
| `src/components/overlay/OverlayPanel.tsx` | modify | Backend-synced timer |
| `src/components/recorder/AudioControls.tsx` | modify | Disable system-audio toggle when unsupported |
| `.github/workflows/ci.yml` | new | 3-OS matrix |

## Config & defaults

| Setting | Default | Notes |
|---------|---------|-------|
| Output audio | AAC 128k, 48 kHz stereo | FFmpeg resamples every source to this |
| Frame channel bound | 8 | unchanged |
| Pacer max duplicate burst | 2 s of frames | caps a long freeze so it can't cause a burst of writes |
| FFmpeg lookup order | sidecar → `TAPEIT_FFMPEG` env → OS known paths → PATH | |
| Min macOS for system audio | 13.0 (ScreenCaptureKit audio) | below 13 the toggle is disabled |

## Out of scope / later

- GPU encoders (NVENC/VideoToolbox/VAAPI), zero-copy FFmpeg bindings: Phase 1.5
- Webcam/annotations: Phase 2
