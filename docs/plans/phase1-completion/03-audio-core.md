# Phase 3 — Audio Core: Streaming WAV + FFmpeg Mixing

**Context:** Phase 2 made video a true constant frame rate, so the video duration now matches wall-clock time minus pauses. Audio has three problems in `src-tauri/src/audio/capture.rs`:
1. `probe_audio_config` (line 172) returns the **system** device's rate/channels, and `mix_and_trim` (line 64) sums mic and system sample-by-sample. A mono/44.1 kHz mic mixed into a stereo/48 kHz buffer sounds garbled and plays at the wrong speed.
2. `build_stream` (line 245) supports only F32/I16; other formats fail and the error is only logged.
3. All samples stay in a `Vec<f32>` for the whole recording (~1.4 GB/hour of stereo).

This phase streams each source to its **own WAV in its native format** and lets FFmpeg resample, align and mix. Master plan: `00-master-plan.md`.

## What to build

### 1. `src-tauri/src/audio/wav.rs` (new): streaming WAV writer
```rust
pub struct WavStreamWriter { file: BufWriter<File>, data_bytes: u64, sample_rate: u32, channels: u16 }
impl WavStreamWriter {
    pub fn create(path: &Path, sample_rate: u32, channels: u16) -> io::Result<Self>; // writes 44-byte header, sizes = 0
    pub fn write_f32(&mut self, samples: &[f32]) -> io::Result<()>;                   // stores IEEE float 32-bit (format tag 3)
    pub fn finalize(self) -> io::Result<()>;                                          // seek back, patch RIFF + data sizes
}
```
- Use **32-bit float** WAV (format tag 3) to avoid quantization. FFmpeg reads it natively.
- If `data_bytes` would exceed `u32::MAX` (~6 h stereo 48 kHz float), log an error and stop writing. That's acceptable for Phase 1.

### 2. Writer thread per source (avoid file I/O in the audio callback)
The cpal callback runs on a real-time thread and must not block on disk. Per source:
- The callback converts samples to `f32` and pushes a `Vec<f32>` chunk into `std::sync::mpsc::sync_channel(256)` with `try_send` (drop and count if full; log the count at the end).
- A `tapeit-audio-writer-{mic|sys}` thread receives chunks and calls `write_f32`.
- **The first chunk records `first_sample_at: Instant`** (actual stream start, not thread-spawn time). This fixes the sync error at `capture.rs:159`.

### 3. All sample formats
Replace the F32/I16 match in `build_stream` with a generic helper:
```rust
fn build_input<T: cpal::SizedSample + cpal::Sample>(device, config, tx, paused) -> Result<Stream, String>
where f32: cpal::FromSample<T>
```
Dispatch over `I8, I16, I32, I64, U8, U16, U32, U64, F32, F64` and convert with `f32::from_sample`.

### 4. New `AudioHandle` shape
```rust
pub struct AudioTrack { pub path: PathBuf, pub sample_rate: u32, pub channels: u16, pub first_sample_at: Option<Instant>, pub dropped_chunks: u64 }
impl AudioHandle {
    pub fn stop_and_finalize(self) -> Vec<AudioTrack>; // signals stop, joins writer threads, finalizes WAVs
}
pub fn start_audio_capture(record_mic: bool, record_system: bool, is_paused: Arc<AtomicBool>, temp_dir: &Path, stem: &str) -> Result<AudioHandle, String>;
```
- Each source probes **its own** device config. Delete `probe_audio_config` and `mix_and_trim`.
- System-audio creation goes through a function `start_system_audio(...)`. In this phase it keeps the existing Windows loopback code; Phase 4 replaces the body per OS. On non-Windows, return `Err("unsupported")` for now **instead of recording the mic twice**.
- Temp files: `<output_stem>.mic.tmp.wav`, `<output_stem>.sys.tmp.wav` next to the output file.

### 5. Muxer (`src-tauri/src/encoder/video.rs`)
Replace `VideoEncoder::mux_audio` with:
```rust
pub fn mux(video: &Path, tracks: &[AudioTrack], video_start: Instant, video_duration: Duration, output: &Path) -> Result<(), String>;
```
FFmpeg command for each track `i` (input index `i+1`):
- offset `d = first_sample_at − video_start` (seconds, can be negative)
- `d > 0` → `adelay=delays={ms}:all=1`; `d < 0` → `atrim=start={-d},asetpts=PTS-STARTPTS`
- then `aresample=48000,aformat=channel_layouts=stereo`
- multiple tracks → `amix=inputs=N:duration=longest:normalize=0`; one track → no amix
- `-map 0:v -map "[aout]" -c:v copy -c:a aac -b:a 128k -t {video_duration}`
- **Remove `-shortest`.**

Pause handling: both video and audio drop data while paused, so the timelines stay aligned. Offsets are measured once, at start.

### 6. Recorder wiring (`src-tauri/src/capture/recorder.rs`)
- `ScreenRecorder.stop()` (line 376) only sets the flags. The capture thread owns the `AudioHandle` (move it in at `start`) and calls `stop_and_finalize()` after `encoder.finish()`. This removes the `sleep(200ms)` at line 304 and the buffer draining at lines 306-337.
- Fallback stays the same: if the mux fails or no tracks exist → rename the video temp to the output (existing pattern, lines 351-359).
- Always delete the temp WAVs.

### 7. Remove dead code
Delete `VideoEncoder::encode_frames`, `encode_with_ffmpeg_cli`, `write_wav`, `get_frame_*` from `encoder/video.rs`, and `AudioData` if unused. Update `audio/mod.rs` re-exports.

## Design constraints
- Never lock a mutex in the audio callback (use `try_send` only).
- `cpal::Stream` is `!Send`: streams stay on `tapeit-audio`, as today.
- A source that fails to start must not stop the recording; log it and continue with the remaining tracks.

## Tests
- `wav.rs`: write 1000 frames, finalize, re-read the header and assert the sizes (in a temp dir).
- Mux filter-graph builder: make it a pure fn `build_filter(tracks_offsets) -> String` and unit-test the positive/negative/zero offset and 1/2-track cases.

## Acceptance criteria
- [ ] Mic-only, system-only and both: audio plays at the correct pitch and speed (test a mono 44.1 kHz mic against 48 kHz stereo output)
- [ ] Clap test: A/V offset < 100 ms at start and at the end of a 5-minute recording
- [ ] A 30-minute recording keeps memory use flat (no growth from audio)
- [ ] Audio length == video length (no truncation)
- [ ] Temp WAV/MP4 files removed after success and after a mux failure
