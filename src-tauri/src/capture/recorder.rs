use std::path::{Path, PathBuf};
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

use crate::audio::{start_audio_capture, AudioHandle, AudioTrack};
use crate::encoder::{mux, StreamingEncoder};

use super::frame::RawFrame;
use super::pacer::{ActiveClock, FramePacer};

/// Stop audio (if any) and delete its temp WAVs without muxing.
fn discard_audio(audio: Option<AudioHandle>) {
    if let Some(audio) = audio {
        remove_tracks(&audio.stop_and_finalize());
    }
}

fn remove_tracks(tracks: &[AudioTrack]) {
    for t in tracks {
        if let Err(e) = std::fs::remove_file(&t.path) {
            log::warn!("Failed to remove temp audio {:?}: {}", t.path, e);
        }
    }
}

/// Move the video-only temp file into place as the final output.
fn save_video_only(video_tmp: &Path, output: &Path) {
    // A failed mux may have left a partial output; rename won't overwrite on Windows.
    let _ = std::fs::remove_file(output);
    if let Err(e) = std::fs::rename(video_tmp, output) {
        log::error!("Failed to move {:?} to {:?}: {}", video_tmp, output, e);
    }
}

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
pub(super) struct SendOptions(pub(super) Options);
unsafe impl Send for SendOptions {}
impl SendOptions {
    pub(super) fn into_inner(self) -> Options {
        self.0
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum RecordingState {
    Idle,
    Recording,
    Paused,
    Encoding,
}

/// Payload of the `recording-state` event.
#[derive(Clone, Serialize)]
struct StatePayload {
    state: RecordingState,
}

/// Payload of the `recording-failed` event.
#[derive(Clone, Serialize)]
struct FailedPayload {
    message: String,
}

fn emit_state(app: &AppHandle, s: RecordingState) {
    if let Err(e) = app.emit("recording-state", StatePayload { state: s }) {
        log::warn!("Failed to emit recording-state {:?}: {}", s, e);
    }
}

/// Update the state and notify every window. The state lock is released
/// before emitting.
fn set_state(state: &Mutex<RecordingState>, app: &AppHandle, s: RecordingState) {
    *state.lock().unwrap() = s;
    emit_state(app, s);
}

/// Record `msg` as the last error, emit `recording-failed`, and go `Idle`.
fn fail(
    state: &Mutex<RecordingState>,
    last_error: &Mutex<Option<String>>,
    app: &AppHandle,
    msg: String,
) {
    log::error!("{}", msg);
    *last_error.lock().unwrap() = Some(msg.clone());
    if let Err(e) = app.emit("recording-failed", FailedPayload { message: msg }) {
        log::warn!("Failed to emit recording-failed: {}", e);
    }
    set_state(state, app, RecordingState::Idle);
}

/// Cheap, cloneable handle for pause/resume. Callers take it out of the
/// `RecorderState` mutex and drop that lock before calling, so no global
/// lock is held while events are emitted.
#[derive(Clone)]
pub struct RecorderControl {
    state: Arc<Mutex<RecordingState>>,
    is_paused: Arc<AtomicBool>,
    clock: Arc<Mutex<Option<ActiveClock>>>,
    app: Option<AppHandle>,
}

impl RecorderControl {
    pub fn pause(&self) -> Result<(), String> {
        self.transition(RecordingState::Recording, RecordingState::Paused, "Not recording")
    }

    pub fn resume(&self) -> Result<(), String> {
        self.transition(RecordingState::Paused, RecordingState::Recording, "Not paused")
    }

    fn transition(
        &self,
        from: RecordingState,
        to: RecordingState,
        err: &str,
    ) -> Result<(), String> {
        {
            // Check-and-set under one lock so concurrent callers can't both win.
            let mut s = self.state.lock().unwrap();
            if *s != from {
                return Err(err.into());
            }
            let paused = to == RecordingState::Paused;
            self.is_paused.store(paused, Ordering::Relaxed);
            if let Some(clock) = self.clock.lock().unwrap().as_mut() {
                if paused {
                    clock.pause();
                } else {
                    clock.resume();
                }
            }
            *s = to;
        }
        if let Some(app) = &self.app {
            emit_state(app, to);
        }
        Ok(())
    }
}

pub struct ScreenRecorder {
    state: Arc<Mutex<RecordingState>>,
    is_paused: Arc<AtomicBool>,
    stop_flag: Option<Arc<AtomicBool>>,
    last_error: Arc<Mutex<Option<String>>>,
    /// Active (un-paused) recording time; `None` before the first recording.
    clock: Arc<Mutex<Option<ActiveClock>>>,
    app: Option<AppHandle>,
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
            last_error: Arc::new(Mutex::new(None)),
            clock: Arc::new(Mutex::new(None)),
            app: None,
        }
    }

    pub fn state(&self) -> RecordingState {
        *self.state.lock().unwrap()
    }

    /// Handle for pause/resume that can be used after dropping the
    /// `RecorderState` lock.
    pub fn control(&self) -> RecorderControl {
        RecorderControl {
            state: Arc::clone(&self.state),
            is_paused: Arc::clone(&self.is_paused),
            clock: Arc::clone(&self.clock),
            app: self.app.clone(),
        }
    }

    /// Active (un-paused) time of the current or last recording, in ms.
    pub fn elapsed_ms(&self) -> u64 {
        self.clock
            .lock()
            .unwrap()
            .map(|c| c.elapsed().as_millis() as u64)
            .unwrap_or(0)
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

        // Reset per-recording state
        self.is_paused.store(false, Ordering::Relaxed);
        *self.last_error.lock().unwrap() = None;
        *self.clock.lock().unwrap() = Some(ActiveClock::new());
        self.app = Some(app_handle.clone());

        // Start audio capture if requested. Each source streams to its own
        // temp WAV next to the output; the capture thread owns the handle and
        // finalizes it after the video encode.
        let audio: Option<AudioHandle> = if record_mic || record_system_audio {
            let temp_dir = output_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            if let Err(e) = std::fs::create_dir_all(&temp_dir) {
                log::error!("Failed to create output dir {:?}: {}", temp_dir, e);
            }
            let stem = output_path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "tapeit".into());
            match start_audio_capture(
                record_mic,
                record_system_audio,
                Arc::clone(&self.is_paused),
                &temp_dir,
                &stem,
            ) {
                Ok(handle) => Some(handle),
                Err(e) => {
                    log::error!("Audio capture failed to start, continuing without audio: {}", e);
                    None
                }
            }
        } else {
            None
        };
        let has_audio = audio.is_some();

        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = Some(Arc::clone(&stop_flag));

        let state = Arc::clone(&self.state);
        let is_paused = Arc::clone(&self.is_paused);
        let last_error = Arc::clone(&self.last_error);

        // Set state to recording. The event is emitted from the capture
        // thread so we don't emit while the caller holds RecorderState.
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
                // Announce the current state (normally Recording; Paused if the
                // user paused before this thread got scheduled).
                let initial = *state.lock().unwrap();
                emit_state(&app_handle, initial);
                let set_error = |msg: String| fail(&state, &last_error, &app_handle, msg);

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
                        discard_audio(audio);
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
                        // Stopped before any frame arrived, or the reader failed
                        // (capturer build / first frame rejected / capture ended).
                        let user_stopped = stop_flag.swap(true, Ordering::Relaxed);
                        discard_audio(audio);
                        let reader_error = last_error.lock().unwrap().clone();
                        match reader_error {
                            Some(msg) => set_error(msg),
                            None if !user_stopped => set_error(
                                "Capture ended before any frame was received".into(),
                            ),
                            None => set_state(&state, &app_handle, RecordingState::Idle),
                        }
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
                            stop_flag.store(true, Ordering::Relaxed);
                            discard_audio(audio);
                            set_error(format!("Failed to start encoder: {}", e));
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
                set_state(&state, &app_handle, RecordingState::Encoding);
                log::info!("Finalizing encoding to {:?}", output_path);

                let video_duration = match encoder.finish() {
                    Ok(v) => {
                        log::info!(
                            "Video encoded to {:?}: {} frames, {:.2}s",
                            v.path,
                            v.frames,
                            v.duration.as_secs_f64()
                        );
                        v.duration
                    }
                    Err(e) => {
                        discard_audio(audio);
                        set_error(format!("Encoding failed: {}", e));
                        return;
                    }
                };

                // Stop audio now that the video is done (any extra tail is cut
                // by `-t`), then mux the tracks that captured anything.
                if let Some(audio) = audio {
                    let tracks = audio.stop_and_finalize();
                    let usable: Vec<AudioTrack> = tracks
                        .iter()
                        .filter(|t| t.first_sample_at.is_some())
                        .cloned()
                        .collect();

                    if usable.is_empty() {
                        save_video_only(&video_output, &output_path);
                        log::info!("Recording saved to {:?} (no audio captured)", output_path);
                    } else {
                        match mux(
                            &video_output,
                            &usable,
                            video_start_instant,
                            video_duration,
                            &output_path,
                        ) {
                            Ok(()) => {
                                let _ = std::fs::remove_file(&video_output);
                                log::info!("Recording saved to {:?}", output_path);
                            }
                            Err(e) => {
                                log::warn!("Audio mux failed ({}), saving video-only", e);
                                save_video_only(&video_output, &output_path);
                            }
                        }
                    }
                    remove_tracks(&tracks);
                } else {
                    log::info!("Recording saved to {:?}", output_path);
                }

                // Emit event to frontend with saved file path
                let path_str = output_path.to_string_lossy().to_string();
                // Go Idle first so Record works as soon as the UI sees the save.
                set_state(&state, &app_handle, RecordingState::Idle);
                let _ = app_handle.emit("recording-saved", path_str);
            })
            .map_err(|e| format!("Failed to spawn capture thread: {}", e))?;

        Ok(())
    }

    /// Signal the capture thread to stop. It finishes the video, then stops
    /// and finalizes audio and muxes.
    pub fn stop(&mut self) -> Result<(), String> {
        if let Some(flag) = self.stop_flag.take() {
            flag.store(true, Ordering::Relaxed);
            // Freeze the elapsed clock at the stop moment.
            if let Some(clock) = self.clock.lock().unwrap().as_mut() {
                clock.pause();
            }
            Ok(())
        } else {
            Err("No active recording to stop".into())
        }
    }
}
