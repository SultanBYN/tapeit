# Phase 4 — Native System Audio on macOS and Linux

**Context:** Phase 3 introduced per-source streaming WAV tracks and a `start_system_audio(...)` seam in `src-tauri/src/audio/capture.rs`. Only Windows works (cpal WASAPI loopback: building an input stream on the default **output** device). scap 0.0.8 has no audio API. This phase adds real system-audio capture on macOS and Linux behind one trait, and tells the UI whether it's available. Master plan: `00-master-plan.md`.

## What to build

### 1. `src-tauri/src/audio/system/mod.rs` (new)
```rust
pub type ChunkSender = std::sync::mpsc::SyncSender<Vec<f32>>;

pub struct SystemAudioFormat { pub sample_rate: u32, pub channels: u16 }

pub trait SystemAudioSource {
    /// Begin delivering interleaved f32 chunks to `tx`. Must not block the caller.
    fn start(&mut self, tx: ChunkSender, paused: Arc<AtomicBool>) -> Result<SystemAudioFormat, String>;
    fn stop(&mut self);
}

pub fn create() -> Result<Box<dyn SystemAudioSource>, String>; // per-OS impl
pub fn is_supported() -> SupportInfo;                           // for the UI

#[derive(Serialize)]
pub struct SupportInfo { pub supported: bool, pub reason: Option<String> }
```
The Phase 3 writer thread consumes `tx`'s receiver the same way it does for the mic. The source lives on the `tapeit-audio` thread, so `Send` isn't required.

### 2. Windows: `system/windows.rs`
Move the existing loopback code from `build_system_audio_stream` (`capture.rs:215-226`) here. `is_supported()` → `true` when a default output device exists.

### 3. macOS: `system/macos.rs` (ScreenCaptureKit audio, macOS 13+)
- Dependency: the `screencapturekit` crate (pin an exact version at least 2 weeks old; check its current API). Add it under `[target.'cfg(target_os = "macos")'.dependencies]`.
- Build an `SCStream` with `SCStreamConfiguration { captures_audio: true, excludes_current_process_audio: true, sample_rate: 48000, channel_count: 2 }`, a content filter on the main display, and a **minimal 2×2 video size** (SCK requires a video config; we discard video output). Add an output handler for `SCStreamOutputType::Audio`.
- Audio arrives as `CMSampleBuffer`, usually **non-interleaved float32** (one buffer per channel). Interleave it before sending.
- `is_supported()`: macOS ≥ 13 (check via `sysctl kern.osproductversion` or `NSProcessInfo`) and the screen-recording permission (`scap::has_permission()`). The reason strings are "Requires macOS 13+" and "Grant Screen Recording permission".
- Note: this is a second SCStream alongside scap's video stream. That's acceptable; macOS allows multiple streams per process.

### 4. Linux: `system/linux.rs` (PulseAudio monitor source; works on PipeWire via pipewire-pulse)
- Dependency: `libpulse-binding` + `libpulse-simple-binding` (Linux target only). `libpulse-dev` is already installed in CI (Phase 1).
- Open a `Simple` record stream on device `"@DEFAULT_MONITOR@"`, spec `F32le / 48000 / 2`. Run a dedicated `tapeit-pulse-reader` thread looping `read()` into 10 ms chunks → `tx`. `stop()` sets a flag and joins the thread.
- `is_supported()`: try connecting to the Pulse server once (`Simple::new` and drop it). On failure the reason is "PulseAudio/PipeWire-Pulse not running".
- Fallback idea (not required): scan cpal input devices for a name ending in `.monitor`. Only do this if pulse-simple is unavailable.

### 5. Command + UI
- `src-tauri/src/commands/mod.rs`: `#[tauri::command] get_audio_capabilities() -> AudioCapabilities { system: SupportInfo, microphone: SupportInfo }`. For the mic: `cpal::default_host().default_input_device().is_some()`. Register it in `main.rs` `generate_handler!`.
- `src/stores/recorder.ts`: load the capabilities in `loadSources()`. If the system audio is unsupported, force `recordAudio=false`.
- `src/components/recorder/AudioControls.tsx`: disable the toggle and show the `reason` as helper text/tooltip.

## Files to create
- `src-tauri/src/audio/system/{mod,windows,macos,linux}.rs`

## Files to modify
- `src-tauri/src/audio/capture.rs` (call `system::create()`; delete `build_system_audio_stream`)
- `src-tauri/src/audio/mod.rs`, `src-tauri/Cargo.toml`, `src-tauri/src/commands/mod.rs`, `src-tauri/src/main.rs`
- `src/stores/recorder.ts`, `src/components/recorder/AudioControls.tsx`

## Design constraints
- Gate each module with `#[cfg(target_os = "...")]`. On any other OS, `create()` returns `Err` and `is_supported()` returns `false`.
- Never record the mic as a stand-in for system audio.
- Exclude Tapeit's own audio where the OS allows it (macOS flag). On Windows/Linux this isn't possible with loopback and isn't needed (Tapeit makes no sound).
- macOS: the SCK callback queue is not the audio thread. Use `try_send` there too.

## Acceptance criteria
- [ ] macOS 13+: YouTube audio is captured with the mic off; the toggle is disabled with a reason on macOS 12
- [ ] Linux (Ubuntu 22.04 PipeWire and a PulseAudio distro): system audio captured
- [ ] Windows: no regression
- [ ] `get_audio_capabilities` reflects reality on each OS; the UI disables unsupported toggles
- [ ] CI is green on all three OSes
