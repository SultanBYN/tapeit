# Phase 7 — FFmpeg Distribution, OS Permissions & Release Bundles

**Context:** Phases 1–6 made recording correct on all three OSes in dev mode. Shipping still fails because:
- `Command::new("ffmpeg")` (`encoder/video.rs`) relies on PATH. Users rarely have FFmpeg, and macOS GUI apps launched from Finder don't inherit the shell PATH, so `/opt/homebrew/bin` isn't seen.
- macOS needs `NSMicrophoneUsageDescription` (otherwise the app crashes or is silently denied on mic access) and a screen-recording usage string.
- There's no CI job producing installers.
Master plan: `00-master-plan.md`.

## What to build

### 1. `src-tauri/src/utils/ffmpeg.rs` (new)
```rust
pub fn ffmpeg_path() -> &'static Path;           // resolved once (OnceLock), logged at startup
pub fn ffmpeg_command() -> std::process::Command; // Command::new(ffmpeg_path()) + CREATE_NO_WINDOW on Windows
pub fn check() -> Result<String, String>;        // runs `-version`, returns first line
```
Lookup order:
1. Tauri sidecar: `ffmpeg` (or `ffmpeg.exe`) next to `std::env::current_exe()`. Tauri installs `externalBin` there, without the target-triple suffix.
2. `TAPEIT_FFMPEG` env var
3. Known paths: macOS `/opt/homebrew/bin/ffmpeg`, `/usr/local/bin/ffmpeg`; Linux `/usr/bin/ffmpeg`, `/usr/local/bin/ffmpeg`, `/snap/bin/ffmpeg`
4. `"ffmpeg"` (PATH)

- **Windows:** set `CREATE_NO_WINDOW` (0x08000000) via `std::os::windows::process::CommandExt::creation_flags`. Otherwise release builds (`windows_subsystem = "windows"`, `main.rs:2`) flash a console window for every FFmpeg spawn.
- Replace every `Command::new("ffmpeg")` in `encoder/video.rs` (and `screenshot.rs` if it's used there) with `ffmpeg_command()`.
- Command `check_ffmpeg() -> Result<String,String>`, called at app start. The store shows a persistent error banner with install guidance if it fails.

### 2. Bundle FFmpeg as a sidecar
- `src-tauri/tauri.conf.json` → `"bundle": { "externalBin": ["binaries/ffmpeg"] }`.
- Binaries are named `src-tauri/binaries/ffmpeg-<target-triple>[.exe]` (`x86_64-pc-windows-msvc`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`). **Don't commit them**: add `src-tauri/binaries/` to `.gitignore` and fetch them in CI with a script.
- `scripts/fetch-ffmpeg.{ps1,sh}`: download pinned **LGPL static builds plus libx264 → GPL**. Decide: Tapeit uses libx264, so the bundled build is GPL. Either accept GPL for the distributed bundle (document it in the README and ship the license text), or switch to the OS encoders (`h264_mf` on Windows, `h264_videotoolbox` on macOS) with an LGPL build. **Recommendation for Phase 1:** GPL build + license notice; revisit with GPU encoders in Phase 1.5.
- Verify the download with a pinned SHA-256 in the script.
- Dev mode: if the sidecar is absent, the resolver falls through to PATH, so `cargo tauri dev` keeps working.

### 3. macOS permissions
- New `src-tauri/Info.plist` (Tauri 2 merges it automatically):
  - `NSMicrophoneUsageDescription`: "Tapeit records your microphone when you enable it."
  - `NSScreenCaptureUsageDescription`: "Tapeit records your screen."
- `tauri.conf.json` → `bundle.macOS.minimumSystemVersion: "12.3"` (ScreenCaptureKit; system audio needs 13, gated in Phase 4).
- Entitlements are only needed if hardened runtime/notarization is enabled. Add `src-tauri/entitlements.plist` with `com.apple.security.device.audio-input` and leave signing/notarization as a documented manual step (requires an Apple Developer ID).

### 4. Linux
- Document the runtime deps in the README: `libwebkit2gtk-4.1`, `libgtk-3`, `pipewire`, `xdg-desktop-portal` (+ backend for the DE), `libpulse`.
- `tauri.conf.json` → `bundle.linux.deb.depends` with the same list. AppImage bundles most of them.
- Wayland: scap uses the ScreenCast portal, so the user picks the screen in the portal dialog. Note in the UI that the source list may show one "portal" entry.

### 5. Release CI (`.github/workflows/release.yml`)
- Trigger: tag `v*` (and `workflow_dispatch`).
- Matrix: windows-latest (msi/nsis), macos-latest (aarch64 dmg) + macos-13 (x86_64 dmg), ubuntu-24.04 (deb, AppImage; 22.04 cannot build libspa 0.8 — see 01).
- Steps: checkout → toolchains → linux deps (same as `ci.yml`) → `scripts/fetch-ffmpeg` → `tauri-apps/tauri-action` (pin the version) creating a **draft** GitHub release.
- Bundle size check: log the installer sizes. FFmpeg adds about 30–80 MB, which breaks the "~5 MB" claim; update the docs in Phase 8 accordingly ("~5 MB app + FFmpeg").

## Files to create
- `src-tauri/src/utils/ffmpeg.rs`, `src-tauri/Info.plist`, `src-tauri/entitlements.plist`
- `scripts/fetch-ffmpeg.ps1`, `scripts/fetch-ffmpeg.sh`, `.github/workflows/release.yml`

## Files to modify
- `src-tauri/src/utils/mod.rs`, `src-tauri/src/encoder/video.rs`, `src-tauri/src/commands/mod.rs`, `src-tauri/src/main.rs`
- `src-tauri/tauri.conf.json`, `.gitignore`, `src/stores/recorder.ts`, `src/components/recorder/RecorderPanel.tsx`

## Acceptance criteria
- [ ] A fresh Windows VM with no FFmpeg: the installed app records with audio, and no console window flashes
- [ ] macOS (launched from Finder): the mic permission prompt appears, and recording works via the sidecar
- [ ] Ubuntu 22.04 (.deb and AppImage): records with system audio
- [ ] Removing the sidecar shows the "FFmpeg not found" banner instead of failing at record time
- [ ] `release.yml` produces a draft release with all installers
