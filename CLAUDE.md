# CLAUDE.md - Tapeit

## Project Overview

**Tapeit** is a lightweight, cross-platform screen recorder built with **Tauri 2 + Rust + SolidJS**. It targets Windows, macOS, and Linux. The app itself is ~5 MB (native WebView instead of Electron); installers also bundle FFmpeg as a sidecar (~45–80 MB depending on platform).

## Architecture

### High-Level Architecture

```
┌─────────────────────────────────────────────┐
│       SolidJS Frontend (TypeScript)         │
│                                             │
│  ┌──────────────┐   ┌──────────────────┐    │
│  │  Main Window │   │  Overlay Window  │    │
│  │  (380x520)   │   │  (280x56)        │    │
│  │              │   │                  │    │
│  │ RecorderPanel│   │ OverlayPanel     │    │
│  │  SourcePicker│   │  Dot + Timer     │    │
│  │  AudioCtrls  │   │  (drag region)   │    │
│  │  FPS / Dir   │   │  Pause/Stop Btns │    │
│  │  Rec / Shot  │   │                  │    │
│  └──────┬───────┘   └────────┬─────────┘    │
│  useRecorderStore()          │ invoke()     │
│  (Solid signals, driven by backend events)  │
└─────────┬────────────────────┴──────────────┘
          │ Tauri IPC (invoke)  ▲ events (emit)
          ▼                     │
┌─────────────────────────────────────────────┐
│          Rust Backend (Tauri 2)             │
│  commands/mod.rs ← IPC command handlers     │
│  main.rs ← window commands + global hotkeys │
│  ┌────────┐ ┌─────────┐ ┌─────────────────┐ │
│  │Capture │ │ Encoder │ │ Audio           │ │
│  │ (scap) │ │ (FFmpeg │ │ mic: cpal       │ │
│  │ +pacer │ │ sidecar)│ │ sys: per-OS     │ │
│  └────────┘ └─────────┘ └─────────────────┘ │
│  utils/ffmpeg.rs ← FFmpeg path resolver     │
└─────────────────────────────────────────────┘
```

### Window Management Flow

```
[User clicks Record / Ctrl+Shift+R]
    │
    ├──> start_recording() ──> Rust spawns tapeit-capture thread
    ├──> show_overlay()    ──> Creates floating overlay window
    └──> minimize_main()   ──> Minimizes main config window

[User clicks Stop on overlay / main window / Ctrl+Shift+R]
    │
    ├──> stop_recording()  ──> Stops capture, finishes encode + mux
    ├──> hide_overlay()    ──> Closes overlay window
    └──> restore_main()    ──> Restores main window to foreground
```

On `recording-failed`, the main window store calls `hide_overlay` + `restore_main` itself (the overlay may already be gone).

### Overlay Window Properties (`main.rs` `show_overlay`)
- **Size**: 280x56, not resizable, opened at (20, 20)
- **Always on top**, **skip taskbar**, **undecorated**, no shadow
- **Opaque** (`transparent(false)`, `#141414` background; on macOS `transparent()` isn't called because it needs `macos-private-api`)
- **Draggable** via the dot + timer region only (`startDragging` on mousedown); the buttons are not drag handles
- **Not excluded from capture**: it appears in display recordings
- **Created dynamically**: built via `WebviewWindowBuilder` with `WebviewUrl::App("overlay.html")`, only exists while recording

### Data Flow

1. **Source enumeration**: `get_capture_sources()` → `capture/sources.rs` lists scap displays/windows (on Wayland the ScreenCast portal picks the source).
2. **Start**: `start_recording(config)` spawns `tapeit-capture`, which spawns `tapeit-reader`.
3. **Reader thread** (`tapeit-reader`): blocks on `scap::Capturer::get_next_frame`, drops frames while paused, normalizes the pixel layout (`capture/frame.rs`: bgra/bgr0/rgb0/0bgr/rgb24, row padding stripped) and sends `RawFrame`s over a bounded `sync_channel(8)`.
4. **Encode loop** (`tapeit-capture`): `FramePacer` (`capture/pacer.rs`) does wall-clock CFR pacing on its own monotonic `ActiveClock` (excludes paused time): it drops frames when ahead and re-writes the last frame when behind (static screen) or when the frame shape changes mid-recording. Frames stream to `StreamingEncoder` (`encoder/video.rs`): FFmpeg stdin → libx264 ultrafast CRF 23, yuv420p, odd sizes padded to even. Only the latest frame is held in memory; FFmpeg stderr is drained on `tapeit-ffmpeg-stderr`.
5. **Audio** (`audio/capture.rs`): mic (cpal default input) and system audio (`audio/system/`: WASAPI loopback on Windows, ScreenCaptureKit on macOS 13+, PulseAudio monitor source on Linux) each stream to their own `WavStreamWriter` (`audio/wav.rs`) on a `tapeit-audio-writer-{mic|sys}` thread, as `<stem>.{mic|sys}.tmp.wav`. Chunks are timestamped, honor pause, and are dropped (and counted) rather than blocking.
6. **Finish**: video is written to `<name>.tmp.mp4` when audio is on. `encoder::mux` aligns each WAV to the video start (`adelay`/`atrim`), resamples to 48 kHz stereo, mixes with `amix` (normalize=0), encodes AAC 128k, copies video, and cuts to the video length with `-t`. If the mux fails, the video-only file is kept.
7. **Output**: `tapeit_YYYYMMDD_HHMMSS.mp4` in the configured output dir; `recording-saved` is emitted.
8. **Screenshot**: `take_screenshot` (`capture/screenshot.rs`) uses its own scap capturer (works idle or while recording) and writes PNG via the `png` crate; no FFmpeg.

### FFmpeg resolution (`utils/ffmpeg.rs`)
`ffmpeg_path()` resolves once (`OnceLock`, logged at startup): sidecar `ffmpeg[.exe]` next to the executable (non-empty) → `TAPEIT_FFMPEG` → known paths (macOS `/opt/homebrew/bin`, `/usr/local/bin`; Linux `/usr/bin`, `/usr/local/bin`, `/snap/bin`) → `ffmpeg` on PATH. All spawns go through `ffmpeg_command()`, which sets `CREATE_NO_WINDOW` on Windows. `check_ffmpeg` runs `-version` at UI start; on failure the main window shows a persistent banner and disables Record.

### Concurrency Model

- Capture, frame reading, audio writing and FFmpeg stderr each run on **dedicated named threads** (no async in the frame path).
- Stop is observed promptly: the encode loop polls the frame channel with a timeout, and the reader is not joined.
- Pause/resume goes through `RecorderControl` (shared atomics + `ActiveClock`), so it doesn't wait on the recorder lock; transitions emit `recording-state`.
- Blocking commands that touch native capture or spawn processes (`take_screenshot`, `check_ffmpeg`) are `async` + `spawn_blocking`.

## Tech Stack

| Layer | Technology | Purpose |
|-------|-----------|---------|
| Desktop Shell | Tauri 2 | Native WebView, Rust backend |
| Frontend | SolidJS 1.9 + TypeScript | Fine-grained reactive UI |
| Build Tool | Vite 6 | Multi-page build (main + overlay) |
| Screen Capture | scap 0.0.8 | WGC / ScreenCaptureKit / PipeWire |
| Mic Audio | cpal 0.15 | WASAPI / CoreAudio / ALSA-Pulse |
| System Audio | WASAPI loopback (cpal), screencapturekit, libpulse | Per-OS backends in `audio/system/` |
| Video Encoding | FFmpeg CLI (sidecar) | libx264 H.264 + AAC mux |
| Screenshot | png 0.17 | PNG encoding |

### Platform Matrix

| | Windows 10/11 | macOS | Linux |
|---|---|---|---|
| Screen capture | Windows Graphics Capture | ScreenCaptureKit (12.3+, `minimumSystemVersion`) | PipeWire ScreenCast portal (Wayland) / X11 |
| Microphone | cpal WASAPI | cpal CoreAudio (`NSMicrophoneUsageDescription`) | cpal (ALSA / Pulse) |
| System audio | WASAPI loopback | ScreenCaptureKit audio, **13+ only** (UI disables below) | PulseAudio monitor (PipeWire via pipewire-pulse) |
| FFmpeg | sidecar `ffmpeg.exe`, no console window | sidecar in `Contents/MacOS` | sidecar; `.deb` depends on pipewire, portal, libpulse |
| Installers | msi, nsis | dmg (aarch64 + x86_64) | deb, AppImage (built on Ubuntu 24.04) |

## Project Structure

```
src/                          # SolidJS frontend
├── App.tsx                   # Root component (main window)
├── index.tsx                 # Main window entry point
├── overlay.tsx               # Overlay window entry point
├── components/
│   ├── recorder/             # Main window components
│   │   ├── RecorderPanel.tsx # Config UI, banners (saved/screenshot/error/FFmpeg), controls
│   │   ├── SourcePicker.tsx  # Display/window dropdown (+ Wayland portal hint)
│   │   ├── AudioControls.tsx # Mic + system audio toggles (disabled when unsupported)
│   │   └── Timer.tsx         # Duration display
│   └── overlay/
│       └── OverlayPanel.tsx  # Floating recording controls
├── stores/recorder.ts        # Global state (Solid signals), event listeners
├── styles/                   # global.css, recorder.css, overlay.css
└── utils/format.ts

src-tauri/
├── src/
│   ├── main.rs               # App init, window commands, global shortcuts
│   ├── commands/mod.rs       # Recording/screenshot/capability IPC commands
│   ├── capture/
│   │   ├── recorder.rs       # ScreenRecorder state machine, capture/reader threads, events
│   │   ├── pacer.rs          # ActiveClock + FramePacer (wall-clock CFR)
│   │   ├── frame.rs          # RawFrame + PixelFormat normalization
│   │   ├── screenshot.rs     # One-shot PNG capture
│   │   └── sources.rs        # CaptureSource enumeration + permission check
│   ├── encoder/video.rs      # StreamingEncoder + mux (adelay/atrim/amix)
│   ├── audio/
│   │   ├── capture.rs        # Mic + system capture → per-source WAV writers
│   │   ├── wav.rs            # Streaming WAV writer
│   │   └── system/           # windows.rs / macos.rs / linux.rs backends
│   └── utils/ffmpeg.rs       # FFmpeg path resolver + command builder
├── build.rs                  # Writes an empty sidecar placeholder if none fetched
├── binaries/                 # FFmpeg sidecars (gitignored, fetched)
├── licenses/                 # GPL-3.0 text + FFmpeg notice (bundled resources)
├── Info.plist                # macOS usage descriptions (merged by Tauri)
├── entitlements.plist        # macOS hardened-runtime entitlements (signing only)
└── tauri.conf.json

scripts/fetch-ffmpeg.{sh,ps1} # Pinned + SHA-256-verified FFmpeg download
.github/workflows/ci.yml      # clippy + tests on 3 OSes
.github/workflows/release.yml # tauri-action draft release on v* tags
docs/testing/phase1-qa.md     # Manual release QA matrix
```

## Development

### Prerequisites

- Rust (stable, via rustup), Node.js 18+
- FFmpeg: either on PATH / Homebrew, or run `scripts/fetch-ffmpeg.sh` (or `.ps1`) to fetch the sidecar
- Windows: Visual Studio C++ Build Tools + WebView2
- macOS: Xcode Command Line Tools
- Linux: see the apt list in `.github/workflows/ci.yml` (webkit2gtk-4.1, gtk3, pipewire, pulse, alsa, clang, xdo)

### Commands

```bash
npm install
cargo tauri dev          # or: npx tauri dev  (frontend on port 1420)
cargo tauri build        # production build; fetch the sidecar first
```

### FFmpeg sidecar in dev
`bundle.externalBin` makes tauri-build fail if `src-tauri/binaries/ffmpeg-<triple>[.exe]` is missing, so `build.rs` writes an empty placeholder. The resolver ignores empty sidecars and falls back to `TAPEIT_FFMPEG` / known paths / PATH. Release CI always runs `scripts/fetch-ffmpeg.*` first. To bump FFmpeg, update the URL and all four SHA-256 values in **both** scripts and `src-tauri/licenses/FFmpeg-NOTICE.txt`.

## IPC Commands (Frontend <-> Backend)

| Command | Location | Purpose |
|---------|----------|---------|
| `get_capture_sources()` | commands/mod.rs | List available displays and windows |
| `get_audio_capabilities()` | commands/mod.rs | `{ system, microphone }: { supported, reason }`; UI disables unsupported toggles |
| `check_ffmpeg()` | commands/mod.rs | Async; `Ok(version line)` or `Err` → persistent banner, Record disabled |
| `start_recording(config)` | commands/mod.rs | Begin capture with source, fps, output dir, audio flags |
| `stop_recording()` | commands/mod.rs | Stop capture; encode + mux continue in the background |
| `pause_recording()` / `resume_recording()` | commands/mod.rs | Pause/resume via `RecorderControl` |
| `get_recording_state()` | commands/mod.rs | Current state as JSON string |
| `get_elapsed_ms()` | commands/mod.rs | Active (un-paused) recording time in ms; UI polls every 250 ms |
| `get_last_error()` | commands/mod.rs | Fallback error channel (`recording-failed` is primary) |
| `take_screenshot(sourceId, outputDir)` | commands/mod.rs | Async; saves `tapeit_YYYYMMDD_HHMMSS.png` (idle or while recording) |
| `show_overlay()` / `hide_overlay()` | main.rs | Create / close the overlay window |
| `minimize_main()` / `restore_main()` | main.rs | Minimize / restore + focus the main window |

## Global Shortcuts (`main.rs` setup)

| Shortcut | Action |
|----------|--------|
| `Ctrl+Shift+R` | Toggle recording. Start is delegated to the main window (`shortcut-start-requested`, needs UI config); stop happens in Rust, which also closes the overlay and restores main. Ignored while encoding. |
| `Ctrl+Shift+P` | Toggle pause/resume |
| `Ctrl+Shift+S` | Screenshot of the selected source (`shortcut-screenshot-requested`) |

Handlers react to `ShortcutState::Pressed` only.

## Backend Events

| Event | Payload | Meaning |
|-------|---------|---------|
| `recording-state` | `{ state: "Idle"\|"Recording"\|"Paused"\|"Encoding" }` | Every state transition; the UI status is driven only by this |
| `recording-saved` | path string | Encoding finished |
| `recording-failed` | `{ message }` | Any capture/encoder error; main window shows it and restores windows |
| `shortcut-start-requested` / `shortcut-screenshot-requested` | none | Sent to `main` by the global shortcuts |

## App Configuration

- **App ID**: `com.tapeit.app`, version 0.1.0
- **Main Window**: 380x520, resizable, decorated, centered
- **Bundle**: `externalBin: binaries/ffmpeg`, license resources, macOS `minimumSystemVersion: 12.3`, Linux deb `depends`
- **Output format**: MP4 (H.264 + AAC)
- **FPS options**: 15, 24, 30, 60

## Current State & Known Limitations

### Phase 1 - Complete
- [x] Screen capture from displays and windows, wall-clock CFR output
- [x] Local file saving with timestamp naming (`tapeit_YYYYMMDD_HHMMSS.mp4`)
- [x] Adjustable FPS, pause/resume (file length = active time)
- [x] Floating overlay window (timer + controls, draggable)
- [x] Main window minimize/restore on record start/stop
- [x] Mic + system audio on all three OSes (per-source WAV, FFmpeg mux, video-only fallback)
- [x] Event-driven state machine (`recording-state` / `-saved` / `-failed`)
- [x] Global keyboard shortcuts (R toggle, P pause, S screenshot)
- [x] Screenshot (Ctrl+Shift+S / camera button, PNG)
- [x] FFmpeg sidecar + resolver + missing-FFmpeg banner
- [x] macOS usage descriptions, Linux deb deps, draft-release CI for 3 OSes

### Current Limitations
- Encoding uses the **FFmpeg CLI** (raw frames over a pipe, not zero-copy FFI)
- Software libx264 only, which makes the bundled FFmpeg **GPL**
- macOS builds are unsigned/not notarized (needs an Apple Developer ID; `entitlements.plist` is ready)
- Linux packages are built on Ubuntu 24.04 (22.04 can't build libspa 0.8), so the `.deb` needs glibc 2.39+
- Linux: each screenshot may show the PipeWire portal prompt
- The overlay is visible in display recordings

## Roadmap

- [x] Phase 1: Screen capture + local save + audio
- [ ] Phase 1.5: GPU encoders (`h264_mf` / `h264_videotoolbox` / VAAPI) → LGPL FFmpeg build; zero-copy FFmpeg bindings
- [ ] Phase 2: Webcam overlay + annotations
- [ ] Phase 3: Cloud upload + shareable links
- [ ] Phase 4: Team workspaces + comments
- [ ] Phase 5: Auto-captions (Whisper)

## Design Decisions

1. **Tauri over Electron**: ~5 MB app vs ~150 MB, native performance, Rust backend
2. **SolidJS over React**: Smaller bundle, fine-grained reactivity, no virtual DOM
3. **No system tray**: Floating overlay window for cleaner UX during recording
4. **Dynamic overlay window**: Created via `WebviewWindowBuilder` at runtime — only exists while recording
5. **scap for capture**: Native API abstraction (WGC/SCK/PipeWire) without manual FFI
6. **FFmpeg CLI wrapper for MVP**: Ship fast, upgrade to zero-copy bindings later
7. **Dedicated threads for capture**: Avoids async executor overhead for tight frame loops
8. **FFmpeg does resampling/mixing**: Audio is stored at native rate/channels per source; `aresample` + `amix` at mux time, no DSP in Rust
9. **Wall-clock CFR pacing**: Capture backends are variable-rate; `FramePacer` duplicates/drops so output length tracks real active time
10. **FFmpeg shipped as a sidecar (GPL)**: Users rarely have FFmpeg and macOS GUI apps don't see the shell PATH; the libx264 build makes the bundle GPLv3 (notice + license shipped). Revisit with GPU encoders in Phase 1.5
