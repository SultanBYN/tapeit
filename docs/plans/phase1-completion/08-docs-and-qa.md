# Phase 8 — Documentation & Cross-Platform QA

**Context:** Phases 1–7 completed Phase 1 functionality and packaging. `CLAUDE.md` is out of date in several places: it says shortcuts aren't wired up, says the overlay is 280x72 (actual: `inner_size(280.0, 56.0)`, `main.rs:31`), says "transparent" (actual: `.transparent(false)`), says frames are "stored in-memory" (they're streamed), and claims a ~5 MB bundle. This phase makes the docs match reality and runs a release QA pass. Master plan: `00-master-plan.md`.

## What to build

### 1. `CLAUDE.md`
Update:
- The architecture diagram and data flow: reader thread → `FramePacer` → `StreamingEncoder`; per-source WAV writers; FFmpeg `amix` mux; event model (`recording-state`, `recording-saved`, `recording-failed`).
- The IPC table: add `get_last_error`, `get_elapsed_ms`, `get_audio_capabilities`, `take_screenshot`, `check_ffmpeg`.
- The shortcuts table: Ctrl+Shift+R toggle, Ctrl+Shift+P pause/resume, Ctrl+Shift+S screenshot.
- The overlay window properties, to match `main.rs`.
- The platform matrix (see below).
- The Phase 1 checklist: tick everything off; move "GPU encoding" / "zero-copy FFmpeg" to a Phase 1.5 roadmap entry.
- Design decisions: add "FFmpeg does resampling/mixing", "wall-clock CFR pacing", "FFmpeg shipped as sidecar (GPL)".
- Bundle size: "~5 MB app + bundled FFmpeg".

### 2. `README.md`
- Install instructions per OS, runtime deps (Linux), and macOS permissions.
- Dev setup: Rust via rustup (not the npm `cargo` package), `npm install`, `cargo tauri dev` or `npx tauri dev`.
- A license section for FFmpeg/libx264 (GPL).

### 3. `docs/testing/phase1-qa.md` (new): manual QA matrix
Rows = cases, columns = Windows 10/11, macOS 13+ (Apple Silicon), macOS 12 (Intel, if available), Ubuntu 22.04 Wayland, Ubuntu X11/Fedora.

Cases:
1. Display capture, no audio, 1 min: duration within ±0.2 s
2. Window capture (odd size), resize mid-recording: no crash
3. Static screen 2 min: duration correct
4. Mic only: correct pitch; clap sync < 100 ms
5. System audio only (play a video): captured
6. Mic + system, 10 min: sync at the end < 100 ms; memory flat
7. Pause/resume ×3: timer continuity; file length = active time
8. Stop via the overlay / main window / Ctrl+Shift+R
9. Start via Ctrl+Shift+R
10. Screenshot idle + during recording
11. FFmpeg missing → banner
12. Permission denied (macOS screen/mic) → clear error
13. Encoder failure → `recording-failed` handled, UI recovers
14. Installer from the release workflow installs and runs on a clean machine

Each cell: ✅ / ❌ + issue link. Run it before tagging `v0.1.0`.

### 4. Release
- Bump the version in `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json` to `0.1.0` (already 0.1.0, so confirm) and tag `v0.1.0` once the QA matrix is green, triggering `release.yml`.

## Files to create
- `docs/testing/phase1-qa.md`

## Files to modify
- `CLAUDE.md`, `README.md`

## Acceptance criteria
- [ ] Every statement in CLAUDE.md is verified against code (file/line spot checks)
- [ ] The QA matrix is filled in for at least Windows, macOS 13+ and Ubuntu 22.04
- [ ] Draft release `v0.1.0` exists with installers for all three OSes
