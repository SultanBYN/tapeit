use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use scap::{
    capturer::{Capturer, Options, Resolution},
    Target,
};
use serde::{Deserialize, Serialize};
use std::sync::mpsc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

use crate::audio::{AudioData, AudioHandle, mix_and_trim, start_audio_capture};
use crate::encoder::{StreamingEncoder, VideoEncoder};

use super::frame::RawFrame;
use super::pacer::FramePacer;

/// Write `frame` to the encoder `slots` times. Stops at the first error.
fn write_slots(encoder: &mut StreamingEncoder, frame: &RawFrame, slots: u64) -> Result<(), String> {
    for _ in 0..slots {
        encoder.write_frame(frame)?;
    }
    Ok(())
}

/// Wrapper to send scap Options across threads.
/// SAFETY: Options contains Target which holds HWND/HMONITOR raw pointers.
/// These are process-wide handles on Windows, valid from any thread.
struct SendOptions(Options);
unsafe impl Send for SendOptions {}
impl SendOptions {
    fn into_inner(self) -> Options { self.0 }
}

/// Wrapper to send AppHandle across threads (it's Send but we need to be explicit).
struct SendAppHandle(AppHandle);
unsafe impl Send for SendAppHandle {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum RecordingState {
    Idle,
    Recording,
    Paused,
    Encoding,
}

pub struct ScreenRecorder {
    state: Arc<Mutex<RecordingState>>,
    is_paused: Arc<AtomicBool>,
    stop_flag: Option<Arc<AtomicBool>>,
    audio_handle: Option<AudioHandle>,
    last_error: Arc<Mutex<Option<String>>>,
}

impl Default for ScreenRecorder {
    fn default() -> Self {
        Self::new()
    }
}

impl ScreenRecorder {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(RecordingState::Idle)),
            is_paused: Arc::new(AtomicBool::new(false)),
            stop_flag: None,
            audio_handle: None,
            last_error: Arc::new(Mutex::new(None)),
        }
    }

    pub fn state(&self) -> RecordingState {
        self.state.lock().unwrap().clone()
    }

    /// Take the last error (clears it after reading).
    pub fn take_error(&self) -> Option<String> {
        self.last_error.lock().unwrap().take()
    }

    /// Start capturing frames (and optionally audio) from the given target.
    pub fn start(
        &mut self,
        target: Target,
        output_path: PathBuf,
        fps: u32,
        record_mic: bool,
        record_system_audio: bool,
        app_handle: AppHandle,
    ) -> Result<(), String> {
        let current_state = self.state();
        if current_state != RecordingState::Idle {
            return Err(format!("Cannot start: recorder is in {:?} state", current_state));
        }

        // Reset pause flag
        self.is_paused.store(false, Ordering::Relaxed);

        // Start audio capture on a dedicated thread if requested
        let wants_audio = record_mic || record_system_audio;
        let mut audio_sys_buf = None;
        let mut audio_mic_buf = None;
        let mut audio_sample_rate = 0u32;
        let mut audio_channels = 0u16;
        let mut audio_start_instant = None;

        if wants_audio {
            match start_audio_capture(record_mic, record_system_audio, Arc::clone(&self.is_paused)) {
                Ok(handle) => {
                    audio_sys_buf = handle.system_samples();
                    audio_mic_buf = handle.mic_samples();
                    audio_sample_rate = handle.sample_rate();
                    audio_channels = handle.channels();
                    audio_start_instant = Some(handle.start_instant());
                    self.audio_handle = Some(handle);
                }
                Err(e) => {
                    log::error!("Audio capture failed to start, continuing without audio: {}", e);
                }
            }
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = Some(Arc::clone(&stop_flag));

        let state = Arc::clone(&self.state);
        let is_paused = Arc::clone(&self.is_paused);
        let last_error = Arc::clone(&self.last_error);
        let send_app = SendAppHandle(app_handle);

        // Set state to recording
        *state.lock().unwrap() = RecordingState::Recording;

        let options = Options {
            fps,
            show_cursor: true,
            show_highlight: false,
            target: Some(target),
            output_type: scap::frame::FrameType::BGRAFrame,
            output_resolution: Resolution::_1080p,
            ..Default::default()
        };

        let send_options = SendOptions(options);

        // Spawn capture loop in a background thread
        std::thread::Builder::new()
            .name("tapeit-capture".into())
            .spawn(move || {
                let app_handle = send_app.0;

                // Helper to set error and reset state
                let set_error = |msg: String| {
                    log::error!("{}", msg);
                    *last_error.lock().unwrap() = Some(msg);
                    *state.lock().unwrap() = RecordingState::Idle;
                };

                // Dedicated frame-reader thread. `scap::Capturer::get_next_frame`
                // blocks until the backend delivers a frame, so if it were called
                // directly from the encode loop below, a backend that stalls (or
                // simply hasn't produced the next frame yet) would prevent us from
                // ever observing the stop flag. By isolating the blocking read on
                // its own thread and shipping frames over a bounded channel, the
                // encode loop can poll the stop flag on a timeout and always stop
                // promptly. The bound applies natural backpressure so frames are
                // not accumulated in memory.
                let (frame_tx, frame_rx) = mpsc::sync_channel::<RawFrame>(8);
                let reader_stop = Arc::clone(&stop_flag);
                let reader_paused = Arc::clone(&is_paused);
                let reader_err = Arc::clone(&last_error);
                let _reader = match std::thread::Builder::new()
                    .name("tapeit-reader".into())
                    .spawn(move || {
                        let mut capturer = match Capturer::build(send_options.into_inner()) {
                            Ok(c) => c,
                            Err(e) => {
                                *reader_err.lock().unwrap() =
                                    Some(format!("Failed to build capturer: {:?}", e));
                                return;
                            }
                        };
                        capturer.start_capture();

                        while !reader_stop.load(Ordering::Relaxed) {
                            match capturer.get_next_frame() {
                                Ok(frame) => {
                                    // Drop frames captured while paused so they are
                                    // not encoded, but keep draining the backend.
                                    if reader_paused.load(Ordering::Relaxed) {
                                        continue;
                                    }
                                    // Normalize pixel layout / strip row padding
                                    // here, off the encode thread.
                                    let frame = match RawFrame::try_from(frame) {
                                        Ok(f) => f,
                                        Err(e) => {
                                            log::error!("Capture frame rejected: {}", e);
                                            *reader_err.lock().unwrap() = Some(e);
                                            break;
                                        }
                                    };
                                    if frame_tx.send(frame).is_err() {
                                        break; // encode loop has gone away
                                    }
                                }
                                Err(_) => break, // capture ended / sender side closed
                            }
                        }

                        capturer.stop_capture();
                    }) {
                    Ok(handle) => handle,
                    Err(e) => {
                        set_error(format!("Failed to spawn reader thread: {}", e));
                        return;
                    }
                };

                // Wait for the first frame to learn the capture dimensions,
                // while still honoring the stop flag and build errors.
                let first_frame = loop {
                    match frame_rx.recv_timeout(Duration::from_millis(100)) {
                        Ok(f) => break Some(f),
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if stop_flag.load(Ordering::Relaxed)
                                || last_error.lock().unwrap().is_some()
                            {
                                break None;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break None,
                    }
                };

                let first_frame = match first_frame {
                    Some(f) => f,
                    None => {
                        // Stopped before any frame arrived, or the capturer failed
                        // to build (error already recorded by the reader thread).
                        stop_flag.store(true, Ordering::Relaxed);
                        *state.lock().unwrap() = RecordingState::Idle;
                        return;
                    }
                };

                let (width, height, format) =
                    (first_frame.width, first_frame.height, first_frame.format);
                log::info!(
                    "Capture started: {}x{} {:?} @ {} fps",
                    width,
                    height,
                    format,
                    fps
                );

                // The pacer's start is t = 0 of the output video; audio sync
                // is measured against the same instant.
                let mut pacer = FramePacer::new(fps);
                let video_start_instant = pacer.start();

                // Start FFmpeg process for real-time encoding
                let has_audio = audio_sys_buf.is_some() || audio_mic_buf.is_some();
                let video_output = if has_audio {
                    // If audio will be muxed later, write video to a temp file
                    output_path.with_extension("tmp.mp4")
                } else {
                    output_path.clone()
                };

                let mut encoder =
                    match StreamingEncoder::start(&video_output, width, height, fps, format) {
                        Ok(e) => e,
                        Err(e) => {
                            set_error(format!("Failed to start encoder: {}", e));
                            stop_flag.store(true, Ordering::Relaxed);
                            return;
                        }
                    };

                // Write the first frame
                if let Err(e) = write_slots(&mut encoder, &first_frame, pacer.slots_for_now()) {
                    log::error!("Failed to write first frame: {}", e);
                }

                // Most recent frame, re-written to fill gaps when the backend
                // delivers nothing (static screen) so the output stays CFR.
                // This is the only frame we hold: no accumulation.
                let mut last_frame = first_frame;
                let mut was_paused = false;
                let mut warned_shape_change = false;
                let tick = Duration::from_millis((1000 / fps.max(1)).max(1) as u64);

                // Main encode loop — pull frames from the reader and stream them
                // to FFmpeg, paced to wall clock. The timeout guarantees we
                // re-check the stop flag (and fill gaps) even when no new
                // frames are arriving.
                loop {
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }

                    let paused = is_paused.load(Ordering::Relaxed);
                    if paused != was_paused {
                        if paused {
                            pacer.pause();
                        } else {
                            pacer.resume();
                        }
                        was_paused = paused;
                    }

                    match frame_rx.recv_timeout(tick) {
                        Ok(frame) => {
                            if frame.same_shape(&last_frame) {
                                last_frame = frame;
                            } else if !warned_shape_change {
                                // Window resized / display mode changed. We can't
                                // change the FFmpeg input size mid-stream, so keep
                                // duplicating the last good frame instead.
                                log::warn!(
                                    "Capture changed to {}x{} {:?} (recording is {}x{} {:?});                                      dropping mismatched frames",
                                    frame.width,
                                    frame.height,
                                    frame.format,
                                    width,
                                    height,
                                    format
                                );
                                warned_shape_change = true;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }

                    // 0 while paused or ahead of schedule; >1 to fill a gap.
                    let slots = pacer.slots_for_now();
                    if let Err(e) = write_slots(&mut encoder, &last_frame, slots) {
                        log::error!("Frame write error: {}", e);
                        break;
                    }
                }
                drop(last_frame);
                log::info!(
                    "Paced {} frames ({:.2}s of video)",
                    pacer.frames_written(),
                    pacer.duration().as_secs_f64()
                );

                // Signal the reader to stop and unblock it if it is parked on a
                // full channel. We intentionally do not join it here: if the
                // backend has stalled inside get_next_frame the reader can only
                // exit once the next frame (or a capture error) arrives, and we
                // must not let finalization — and thus the saved file — wait on
                // that. The reader closes itself (and the capture) on its own.
                stop_flag.store(true, Ordering::Relaxed);
                drop(frame_rx);

                // Finalize video encoding (closes FFmpeg stdin, waits for exit)
                *state.lock().unwrap() = RecordingState::Encoding;
                log::info!("Finalizing encoding to {:?}", output_path);

                match encoder.finish() {
                    Ok(v) => log::info!(
                        "Video encoded to {:?}: {} frames, {:.2}s",
                        v.path,
                        v.frames,
                        v.duration.as_secs_f64()
                    ),
                    Err(e) => {
                        log::error!("Encoding failed: {:?}", e);
                        *state.lock().unwrap() = RecordingState::Idle;
                        return;
                    }
                }

                // Mux audio if we have audio data
                if has_audio {
                    std::thread::sleep(std::time::Duration::from_millis(200));

                    // Drain separate buffers
                    let sys_samples = audio_sys_buf
                        .as_ref()
                        .map(|b| std::mem::take(&mut *b.lock().unwrap()))
                        .unwrap_or_default();
                    let mic_samples = audio_mic_buf
                        .as_ref()
                        .map(|b| std::mem::take(&mut *b.lock().unwrap()))
                        .unwrap_or_default();

                    log::info!(
                        "Audio buffers - system: {} samples, mic: {} samples",
                        sys_samples.len(),
                        mic_samples.len()
                    );

                    // Calculate how many samples to trim from the start
                    // (audio capture started before the first video frame)
                    let trim_secs = audio_start_instant
                        .map(|a| video_start_instant.duration_since(a).as_secs_f64())
                        .unwrap_or(0.0);
                    let trim_samples =
                        (trim_secs * audio_sample_rate as f64 * audio_channels as f64) as usize;
                    log::info!(
                        "Audio/video sync: trimming {:.3}s ({} samples) from audio start",
                        trim_secs,
                        trim_samples
                    );

                    // Mix system + mic audio and trim for sync
                    let mixed = mix_and_trim(&sys_samples, &mic_samples, trim_samples);
                    log::info!("Mixed audio: {} samples", mixed.len());

                    if !mixed.is_empty() {
                        let audio_data = AudioData {
                            samples: mixed,
                            sample_rate: audio_sample_rate,
                            channels: audio_channels,
                        };
                        match VideoEncoder::mux_audio(&video_output, &output_path, &audio_data) {
                            Ok(_) => {
                                let _ = std::fs::remove_file(&video_output);
                                log::info!("Recording saved to {:?}", output_path);
                            }
                            Err(e) => {
                                // Fall back to video-only: rename temp to final
                                log::warn!("Audio mux failed ({}), saving video-only", e);
                                let _ = std::fs::rename(&video_output, &output_path);
                            }
                        }
                    } else {
                        // No audio samples collected, rename temp to final
                        let _ = std::fs::rename(&video_output, &output_path);
                        log::info!("Recording saved to {:?} (no audio)", output_path);
                    }
                } else {
                    log::info!("Recording saved to {:?}", output_path);
                }

                // Emit event to frontend with saved file path
                let path_str = output_path.to_string_lossy().to_string();
                let _ = app_handle.emit("recording-saved", path_str);

                *state.lock().unwrap() = RecordingState::Idle;
            })
            .map_err(|e| format!("Failed to spawn capture thread: {}", e))?;

        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), String> {
        // Stop audio capture first (signals audio thread to drop streams)
        if let Some(handle) = self.audio_handle.take() {
            handle.stop();
        }

        if let Some(flag) = self.stop_flag.take() {
            flag.store(true, Ordering::Relaxed);
            Ok(())
        } else {
            Err("No active recording to stop".into())
        }
    }

    pub fn pause(&self) -> Result<(), String> {
        if self.state() != RecordingState::Recording {
            return Err("Not recording".into());
        }
        self.is_paused.store(true, Ordering::Relaxed);
        *self.state.lock().unwrap() = RecordingState::Paused;
        Ok(())
    }

    pub fn resume(&self) -> Result<(), String> {
        if self.state() != RecordingState::Paused {
            return Err("Not paused".into());
        }
        self.is_paused.store(false, Ordering::Relaxed);
        *self.state.lock().unwrap() = RecordingState::Recording;
        Ok(())
    }
}
