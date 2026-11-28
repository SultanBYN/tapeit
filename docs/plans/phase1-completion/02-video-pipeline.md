# Phase 2 — Cross-Platform Video Pipeline & Frame Pacing

**Context:** Phase 1 added CI on Windows, macOS and Linux. Two video problems remain. (1) `src-tauri/src/capture/recorder.rs:223` accepts only `Frame::BGRA`, but scap's Linux PipeWire engine emits `Frame::RGBx/RGB/XBGR/BGRx` (`scap-0.0.8/src/capturer/engine/linux/mod.rs:137-156`), so Linux recording fails with "Unexpected frame format". (2) FFmpeg is told `-framerate <fps>`, but capture is variable-rate: Windows Graphics Capture only fires on screen change and isn't throttled to `fps`; ScreenCaptureKit skips idle frames. Static screens produce short, sped-up videos, and audio then gets cut off at mux. This phase normalizes frames and paces them to a true constant frame rate. Master plan: `00-master-plan.md`.

## What to build

### 1. `src-tauri/src/capture/frame.rs` (new)
```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat { Bgra, Bgr0, Rgb0, Xbgr, Rgb24 }

impl PixelFormat {
    pub fn ffmpeg_name(self) -> &'static str;   // "bgra","bgr0","rgb0","0bgr","rgb24"
    pub fn bytes_per_pixel(self) -> usize;       // 4 or 3
}

pub struct RawFrame {
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,       // tightly packed: width * height * bpp
    pub timestamp_ns: u64,   // scap display_time (informational)
}

impl TryFrom<scap::frame::Frame> for RawFrame { ... }
```
- Map `Frame::BGRA`→`Bgra`, `BGRx`→`Bgr0`, `RGBx`→`Rgb0`, `XBGR`→`Xbgr`, `RGB`→`Rgb24`, `BGR0`→`Bgr0`. Return an `Err` for YUV and others. We request BGRA, but Linux ignores that.
- **Stride:** if `data.len() > width*height*bpp`, treat it as row-padded (`stride = data.len()/height`) and repack the rows. The Windows non-crop path uses `as_raw_buffer()` (`engine/win/mod.rs:90`), which can include row padding at odd widths. Log a debug line the first time this happens.
- Odd dimensions: libx264 yuv420p needs even sizes. Handle it in FFmpeg with `-vf "pad=ceil(iw/2)*2:ceil(ih/2)*2"`, not in Rust.

### 2. `src-tauri/src/capture/pacer.rs` (new)
Use our own monotonic clock (`Instant`), not `display_time`: Windows stamps `SystemTime::now()` and macOS uses PTS, so the units aren't consistent across platforms.
```rust
pub struct FramePacer {
    fps: u32,
    start: Instant,
    paused_total: Duration,
    paused_at: Option<Instant>,
    frames_written: u64,
}
impl FramePacer {
    pub fn new(fps: u32) -> Self;
    pub fn pause(&mut self); pub fn resume(&mut self);
    /// Number of times the *latest* frame should be written so output ≈ wall clock.
    /// 0 = drop (ahead of schedule), 1 = normal, >1 = duplicate to fill a gap.
    pub fn slots_for_now(&mut self) -> u64;
    pub fn frames_written(&self) -> u64;
    pub fn duration(&self) -> Duration; // frames_written / fps
}
```
- `target = floor(active_elapsed * fps) + 1`; `slots = target.saturating_sub(frames_written)`; cap at `2 * fps` per call.
- **Gap filling with no new frames:** in the encode loop's `RecvTimeoutError::Timeout` branch (`recorder.rs:275`), if `slots_for_now() > 0`, rewrite the last frame. To do that, keep `last_frame: Option<RawFrame>` and reduce the recv timeout to `1000/fps` ms.
- Pause: the reader thread already drops frames while paused (`recorder.rs:176`). The encode loop must call `pacer.pause()`/`resume()` when `is_paused` flips (poll it each iteration) so paused time is excluded.

### 3. `StreamingEncoder` changes (`src-tauri/src/encoder/video.rs`)
- `start(output, width, height, fps, format: PixelFormat)` passes `-pixel_format format.ffmpeg_name()` and adds the pad filter.
- `write_frame(&mut self, frame: &RawFrame)` (no longer scap `Frame`).
- Return the written frame count/duration from `finish()` so Phase 3 can pass `-t`.

### 4. Resolution change guard
If a frame arrives with a different `width/height/format` than the first frame (window resized, display mode changed), drop it, keep duplicating `last_frame` so the timeline stays continuous, and log a warning once. Do not restart FFmpeg in Phase 1.

### 5. Recorder wiring (`recorder.rs`)
- The reader thread converts `Frame → RawFrame` before `send`. The channel type becomes `sync_channel::<RawFrame>(8)`.
- The first-frame block (`recorder.rs:223-230`) uses `RawFrame` fields. Remove the BGRA-only match.
- Set `video_start_instant` (`recorder.rs:233`) at pacer creation (same instant as `pacer.start`).

## Files to create
- `src-tauri/src/capture/frame.rs`, `src-tauri/src/capture/pacer.rs`

## Files to modify
- `src-tauri/src/capture/mod.rs` (declare modules)
- `src-tauri/src/capture/recorder.rs`
- `src-tauri/src/encoder/video.rs` (`StreamingEncoder` only; leave `VideoEncoder::mux_audio` for Phase 3)

## Design constraints
- No frame accumulation: hold at most one `last_frame` (about 8 MB at 1080p).
- A 60 fps 4K duplicate write is about 2 GB/s into the pipe. The cap of 2·fps slots per call bounds bursts. If FFmpeg can't keep up, the pacer simply reports more slots next time (self-correcting).
- Keep the reader-thread/stop-flag design from PR #1 unchanged.

## Tests (`cargo test`)
- `pacer`: inject a fake clock (make `now` a parameter of an internal fn). Cases: steady 30 fps input → 1 slot each; a 1 s gap → 30 slots (capped); pause 2 s → no slots accrue; input faster than fps → 0 slots.
- `frame`: stride repack on a 3×2 padded buffer; format mapping table.

## Acceptance criteria
- [ ] 20 s static-screen recording → `ffprobe` duration within ±0.2 s of 20 s (Windows, macOS, Linux)
- [ ] 30 s with 10 s paused → ~20 s file
- [ ] Linux (Wayland/PipeWire) produces a correctly colored video (no red/blue swap)
- [ ] Odd-sized window capture encodes without an FFmpeg error
- [ ] Unit tests pass in CI on all OSes
