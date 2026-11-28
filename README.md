# Tapeit

Lightweight screen recorder built with **Tauri 2 + Rust + SolidJS**, for Windows, macOS and Linux.

The app is ~5 MB; installers also bundle FFmpeg (~45–80 MB depending on platform), so nothing else needs to be installed.

## Features

- Record a display or a single window to MP4 (H.264 + AAC), 15 / 24 / 30 / 60 fps
- Microphone and system audio, mixed and synced to the video
- Pause / resume; the file contains only the active time
- Floating always-on-top overlay with timer, pause and stop
- Screenshots (PNG), while idle or while recording
- Global shortcuts (below)
- Files are named `tapeit_YYYYMMDD_HHMMSS.mp4` / `.png` and saved to `Videos/Tapeit` by default

### Keyboard shortcuts

| Shortcut | Action |
|----------|--------|
| `Ctrl+Shift+R` | Start / stop recording |
| `Ctrl+Shift+P` | Pause / resume |
| `Ctrl+Shift+S` | Screenshot of the selected source |

## Install

Download the installer for your OS from the [Releases](../../releases) page.

### Windows 10/11
Run the `.msi` or the `-setup.exe`. WebView2 is preinstalled on Windows 10/11.

### macOS 12.3+
Open the `.dmg` (`aarch64` for Apple Silicon, `x64` for Intel) and drag Tapeit to Applications.

- **Unsigned build:** the first time, right-click Tapeit → **Open** (or allow it in System Settings → Privacy & Security).
- **Screen Recording:** macOS asks on first capture. If you denied it, enable Tapeit in System Settings → Privacy & Security → **Screen & System Audio Recording**, then restart Tapeit.
- **Microphone:** asked the first time you record with the mic on (Privacy & Security → Microphone).
- **System audio** needs macOS 13 or later; on 12.x the toggle is disabled.

### Linux (x86_64)
- `.deb` (Ubuntu 24.04+ / Debian 13+): `sudo apt install ./Tapeit_*.deb` pulls in the dependencies.
- `.AppImage`: `chmod +x Tapeit_*.AppImage && ./Tapeit_*.AppImage`.

Runtime dependencies (installed automatically by the `.deb`; AppImage bundles most of them):

- `libwebkit2gtk-4.1`, `libgtk-3`
- `pipewire` (screen capture) and `xdg-desktop-portal` plus the backend for your desktop (`xdg-desktop-portal-gnome`, `-kde` or `-wlr`)
- `libpulse` (system audio; works on PipeWire through `pipewire-pulse`)

On Wayland the source list shows a single entry: you choose the screen or window in the system dialog when recording starts. Packages are built on Ubuntu 24.04, so Ubuntu 22.04 isn't supported by the prebuilt `.deb`.

## Development

### Prerequisites
- **Rust** (stable) via [rustup](https://rustup.rs/). Don't use the npm `cargo` package.
- **Node.js** 18+
- **Windows:** Visual Studio C++ Build Tools (Desktop development with C++) and WebView2
- **macOS:** Xcode Command Line Tools (`xcode-select --install`)
- **Linux (Ubuntu 24.04):**
  ```bash
  sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev \
    librsvg2-dev libpipewire-0.3-dev libpulse-dev libasound2-dev libclang-dev libxdo-dev
  ```

### FFmpeg for development
Either install FFmpeg yourself (`winget install Gyan.FFmpeg`, `brew install ffmpeg`, `sudo apt install ffmpeg`), or fetch the same pinned build the installers ship:

```bash
scripts/fetch-ffmpeg.sh          # macOS / Linux
.\scripts\fetch-ffmpeg.ps1       # Windows (PowerShell)
```

This writes `src-tauri/binaries/ffmpeg-<target-triple>` (gitignored) after checking its SHA-256. Tapeit looks for FFmpeg in this order: the bundled sidecar, the `TAPEIT_FFMPEG` environment variable, common install paths (`/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin`, `/snap/bin`), then `PATH`. If none works, the app shows a banner and disables recording.

### Run
```bash
npm install
cargo install tauri-cli@^2   # once; or use `npx tauri` instead of `cargo tauri`
cargo tauri dev              # or: npx tauri dev
```

### Build installers
```bash
scripts/fetch-ffmpeg.sh      # bundle FFmpeg first
cargo tauri build
```

Releases are built by `.github/workflows/release.yml` when a `v*` tag is pushed. It creates a **draft** GitHub release with installers for Windows, macOS (Apple Silicon + Intel) and Linux. Before publishing, run the QA checklist in [`docs/testing/phase1-qa.md`](docs/testing/phase1-qa.md). macOS signing and notarization are a manual step for now (they need an Apple Developer ID; `src-tauri/entitlements.plist` is ready for the hardened runtime).

## Project structure

```
tapeit/
├── src/                      # SolidJS frontend (main window + overlay)
├── src-tauri/
│   ├── src/
│   │   ├── capture/          # scap capture, CFR pacer, screenshots
│   │   ├── audio/            # mic (cpal) + per-OS system audio, WAV writers
│   │   ├── encoder/          # streaming FFmpeg encoder + audio mux
│   │   ├── commands/         # Tauri IPC commands
│   │   └── utils/ffmpeg.rs   # FFmpeg resolver
│   ├── licenses/             # GPL-3.0 + FFmpeg notice (shipped in installers)
│   ├── Info.plist            # macOS permission strings
│   └── tauri.conf.json
├── scripts/fetch-ffmpeg.*    # pinned FFmpeg download
└── docs/
```

See [`CLAUDE.md`](CLAUDE.md) for architecture, IPC commands and events.

## Tech stack

| Layer | Technology |
|-------|-----------|
| Desktop shell | Tauri 2 |
| Frontend | SolidJS + TypeScript, Vite |
| Screen capture | scap (Windows Graphics Capture / ScreenCaptureKit / PipeWire) |
| Audio | cpal (mic, WASAPI loopback), ScreenCaptureKit (macOS system audio), libpulse (Linux system audio) |
| Encoding | FFmpeg CLI: libx264 + AAC |

## License

Tapeit installers include an unmodified **FFmpeg** build that is compiled with `--enable-gpl --enable-version3 --enable-libx264`, so that FFmpeg binary is licensed under the **GNU GPL v3**. Tapeit runs it as a separate program; it is not linked into Tapeit. The GPL text and a notice listing the exact builds and where to get their source are installed with the app (`licenses/GPL-3.0.txt`, `licenses/FFmpeg-NOTICE.txt`, also in [`src-tauri/licenses/`](src-tauri/licenses/)).

- FFmpeg: <https://ffmpeg.org> (source: <https://github.com/FFmpeg/FFmpeg>)
- x264: <https://www.videolan.org/developers/x264.html>

Switching to the OS hardware encoders (planned for Phase 1.5) would allow an LGPL FFmpeg build.

## Roadmap

- [x] Phase 1: Screen capture + local save + audio
- [ ] Phase 1.5: GPU encoders, LGPL FFmpeg, zero-copy encoding
- [ ] Phase 2: Webcam overlay + annotations
- [ ] Phase 3: Cloud upload + shareable links
- [ ] Phase 4: Team workspaces + comments
- [ ] Phase 5: Auto-captions (Whisper)
