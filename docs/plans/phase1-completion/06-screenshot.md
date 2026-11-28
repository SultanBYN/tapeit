# Phase 6 — Screenshot Shortcut (Ctrl+Shift+S)

**Context:** CLAUDE.md lists Ctrl+Shift+S as "registered but not implemented". In reality nothing is registered: `src-tauri/src/main.rs` only registers R and P. Phase 2 added `capture/frame.rs` (`RawFrame` + `PixelFormat`), which normalizes any scap frame. Phase 5 made the frontend event-driven and added the `shortcut-start-requested` pattern. Master plan: `00-master-plan.md`.

## What to build

### 1. `src-tauri/src/capture/screenshot.rs` (new)
```rust
pub fn capture_png(target: scap::Target, output_dir: &Path) -> Result<PathBuf, String>;
```
- Build a `scap::Capturer` with `fps: 30`, `show_cursor: true`, the target, and `FrameType::BGRAFrame`. Start it and take frames on a helper thread with a **2 s timeout**, using the same reader-thread + `recv_timeout` pattern as `recorder.rs:154-210`, because `get_next_frame` blocks.
- Take the **second** frame if it arrives within 300 ms. The first frame can be stale on WGC.
- Convert `RawFrame` → RGBA8 in Rust (swizzle per `PixelFormat`) and encode it with the `png` crate (small, pure Rust). Add `png = "0.17"` to `Cargo.toml`.
- Filename: `tapeit_YYYYMMDD_HHMMSS.png`, in the same dir as the recordings (the same `chrono` format as `commands/mod.rs:35`).

### 2. Command
`src-tauri/src/commands/mod.rs`:
```rust
#[tauri::command]
pub fn take_screenshot(source_id: String, output_dir: String) -> Result<String, String>;
```
- Extract the target lookup from `start_recording` (`commands/mod.rs:40-47`) into `fn find_target(source_id: &str) -> Result<Target, String>` and reuse it.
- Run the capture via `tauri::async_runtime::spawn_blocking` so the IPC thread isn't blocked (make the command `async`).
- Allowed while idle **and** while recording (the scap capturer is independent).

### 3. Shortcut
In `main.rs` `setup`: register `Ctrl+Shift+S`. The handler emits `shortcut-screenshot-requested` to the main window. The store calls `invoke("take_screenshot", { sourceId, outputDir })` with the current selection, then sets `lastScreenshot` / shows a toast-like banner (reuse the `.saved-banner` style from `RecorderPanel.tsx:91`).
- Only react on `ShortcutState::Pressed`. Check `_event.state` in all handlers; today the R/P handlers fire on both press and release, which can double-toggle. Fix that for R and P too.

### 4. UI
Add a small camera button next to Record in `RecorderPanel.tsx` (idle state) that calls the same store action.

## Files to create
- `src-tauri/src/capture/screenshot.rs`

## Files to modify
- `src-tauri/src/capture/mod.rs`, `src-tauri/src/commands/mod.rs`, `src-tauri/src/main.rs`, `src-tauri/Cargo.toml`
- `src/stores/recorder.ts`, `src/components/recorder/RecorderPanel.tsx`, `src/styles/recorder.css`

## Design constraints
- macOS: concurrent SCK streams are fine. Linux: each capture may show a portal prompt. Accept that in Phase 1 and document it.
- Capture the screen as-is. Don't hide the main window or the overlay before capturing (keep Phase 1 simple).

## Tests
- Unit test the RGBA swizzle for each `PixelFormat` with a 1×1 frame.

## Acceptance criteria
- [ ] Ctrl+Shift+S while idle saves a PNG of the selected display, with correct colors on all three OSes
- [ ] Ctrl+Shift+S during recording works and doesn't disturb the recording
- [ ] One key press produces exactly one screenshot (press-only handling), and the R/P shortcuts no longer double-fire
- [ ] Failure (e.g. a closed window target) shows an error banner within 2 s
