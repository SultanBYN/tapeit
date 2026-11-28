# Phase 5 — Recorder State Machine & UI Correctness

**Context:** Phases 2–3 fixed the media pipeline. The control flow still has bugs:
- If encoding fails, `recorder.rs:293-299` sets `Idle` and returns **without emitting an event**. The main window (put into `"encoding"` by the `recording-stopped` listener, `stores/recorder.ts:54`) stays stuck.
- `stopRecording()` in `stores/recorder.ts:177-189` sets `status: "idle"` immediately, while the backend is still `Encoding`. Pressing Record then fails with "Cannot start: recorder is in Encoding state".
- `startTimer()` (`stores/recorder.ts:113`) resets `duration` to 0, so every resume restarts the timer at 0.
- The overlay (`OverlayPanel.tsx:29`) and the main window keep separate JS timers that can drift from the backend.
- The Ctrl+Shift+R handler (`main.rs:89`) only stops. CLAUDE.md says it should toggle start/stop.
- Errors only show up through a one-off 1.5 s poll of `get_last_error` (`stores/recorder.ts:154`).
Master plan: `00-master-plan.md`.

## What to build

### 1. Backend events as the single source of truth
In `src-tauri/src/capture/recorder.rs`, emit an event on **every** state transition via a helper:
```rust
fn set_state(state: &Mutex<RecordingState>, app: &AppHandle, s: RecordingState) // updates + emits "recording-state" with payload
```
- Payload: `{ state: "Idle"|"Recording"|"Paused"|"Encoding" }`.
- Terminal events: `recording-saved` (path, existing) or **`recording-failed`** `{ message: String }`. Emit `recording-failed` from every error path in the capture thread (encoder start failure, first-frame failure, capturer build failure, encoding failure). This replaces the `set_error` closure + `get_last_error` polling. Keep `get_last_error` as a fallback.
- `pause()`/`resume()` emit `recording-state` too. Remove the ad-hoc `recording-paused`/`recording-resumed` emits in `main.rs:140,149` and the manual `recording-stopped` emits in `main.rs:106` and `OverlayPanel.tsx:85`.

### 2. Elapsed time from the backend
- Track `active_elapsed` in `ScreenRecorder` (start `Instant` + paused accumulator, the same logic as `FramePacer`; reuse it if practical).
- Command `get_elapsed_ms() -> u64`. Register it in `main.rs`.
- The frontend (main + overlay) polls every 250 ms while recording/paused and displays `floor(ms/1000)`. Delete the `setInterval` counters in both places.

### 3. Frontend store (`src/stores/recorder.ts`)
- Listen to `recording-state` → map to `status` (lowercase).
- `recording-saved` → `status: "idle"`, `outputPath`.
- `recording-failed` → `status: "idle"`, `error: message`, then `invoke("hide_overlay")` + `invoke("restore_main")`. The main window does this because the overlay may already be gone.
- `stopRecording()`: invoke `stop_recording` only, and let events drive the status. Call `hide_overlay`/`restore_main` here as today.
- `pauseRecording`/`resumeRecording`: no local status mutation; the events do it.

### 4. Overlay (`src/components/overlay/OverlayPanel.tsx`)
- Listen to `recording-state` for `isPaused`.
- Keep the current stop ordering (`restore_main` before `hide_overlay`, see the comment at line 81), minus the manual `emit("recording-stopped")`.

### 5. Ctrl+Shift+R toggle (`src-tauri/src/main.rs`)
- Starting needs the UI's config (source, fps, output dir, audio flags), which lives in the frontend store. On shortcut when `Idle`: emit `shortcut-start-requested` to the `main` window. The store listens and calls `startRecording()`, which already handles the overlay and minimize.
- When `Recording|Paused`: stop (existing logic).
- When `Encoding`: ignore, and log it.

### 6. Permission & source errors
- `src-tauri/src/capture/sources.rs:21-25` silently returns an empty list when permission is missing. Change `get_capture_sources` to return `Result<Vec<CaptureSource>, String>` with `Err("Screen recording permission required. Grant it in System Settings → Privacy & Security → Screen Recording, then restart Tapeit.")` after `request_permission()`. The store already displays the error (`stores/recorder.ts:89`).

## Files to modify
- `src-tauri/src/capture/recorder.rs`, `src-tauri/src/capture/sources.rs`, `src-tauri/src/commands/mod.rs`, `src-tauri/src/main.rs`
- `src/stores/recorder.ts`, `src/components/overlay/OverlayPanel.tsx`, `src/components/recorder/Timer.tsx` (if its props change)

## Design constraints
- `AppHandle` is `Send + Sync + Clone` in Tauri 2. The `SendAppHandle` wrapper in `recorder.rs:28` can be removed; storing a clone in `ScreenRecorder` is fine.
- Never hold the `RecorderState` mutex while emitting or touching windows (deadlock risk with shortcut handlers).
- Events go to all windows (`app.emit`), so the overlay and main window stay in sync.

## Acceptance criteria
- [ ] Force an encoder failure (e.g. rename ffmpeg temporarily) → main window shows the error and returns to idle; the overlay closes
- [ ] Stop from the main window → shows "Encoding video..." until `recording-saved`, and Record can't be pressed during encoding
- [ ] Pause 5 s / resume → the timer continues from where it paused, and the overlay and main window show the same time
- [ ] Ctrl+Shift+R starts when idle (with the currently selected source) and stops when recording
- [ ] macOS without permission → a clear error message instead of an empty source list
