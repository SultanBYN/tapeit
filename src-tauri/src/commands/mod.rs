use std::path::{Path, PathBuf};
use std::sync::Mutex;

use cpal::traits::HostTrait;
use scap::Target;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::audio::system::{self as system_audio, SupportInfo};
use crate::capture::{capture_png, get_available_sources, CaptureSource, ScreenRecorder};

/// Shared recorder state managed by Tauri.
pub struct RecorderState(pub Mutex<ScreenRecorder>);

#[derive(Debug, Serialize, Deserialize)]
pub struct RecordingConfig {
    pub source_id: String,
    pub fps: u32,
    pub output_dir: String,
    pub record_audio: bool,
    pub record_microphone: bool,
}

/// Look up the scap target whose id matches a `CaptureSource` id.
fn find_target(source_id: &str) -> Result<Target, String> {
    scap::get_all_targets()
        .into_iter()
        .find(|t| match t {
            Target::Display(d) => format!("display-{}", d.id) == source_id,
            Target::Window(w) => format!("window-{}", w.id) == source_id,
        })
        .ok_or_else(|| "Capture source not found".to_string())
}

#[tauri::command]
pub fn get_capture_sources() -> Result<Vec<CaptureSource>, String> {
    get_available_sources()
}

/// What audio the UI may offer on this machine right now.
#[derive(Debug, Serialize)]
pub struct AudioCapabilities {
    pub system: SupportInfo,
    pub microphone: SupportInfo,
}

#[tauri::command]
pub fn get_audio_capabilities() -> AudioCapabilities {
    let microphone = if cpal::default_host().default_input_device().is_some() {
        SupportInfo::yes()
    } else {
        SupportInfo::no("No microphone found")
    };
    AudioCapabilities {
        system: system_audio::is_supported(),
        microphone,
    }
}

#[tauri::command]
pub fn start_recording(
    config: RecordingConfig,
    state: State<'_, RecorderState>,
    app: tauri::AppHandle,
) -> Result<String, String> {
    let mut recorder = state.0.lock().map_err(|e| e.to_string())?;

    // Build output file path
    let timestamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
    let filename = format!("tapeit_{}.mp4", timestamp);
    let output_path = PathBuf::from(&config.output_dir).join(&filename);

    let target = find_target(&config.source_id)?;

    recorder.start(
        target,
        output_path.clone(),
        config.fps,
        config.record_microphone,
        config.record_audio,
        app,
    )?;

    Ok(output_path.to_string_lossy().to_string())
}

#[tauri::command]
pub fn stop_recording(state: State<'_, RecorderState>) -> Result<(), String> {
    let mut recorder = state.0.lock().map_err(|e| e.to_string())?;
    recorder.stop()
}

#[tauri::command]
pub fn pause_recording(state: State<'_, RecorderState>) -> Result<(), String> {
    // Release the RecorderState lock before the transition emits.
    let control = state.0.lock().map_err(|e| e.to_string())?.control();
    control.pause()
}

#[tauri::command]
pub fn resume_recording(state: State<'_, RecorderState>) -> Result<(), String> {
    let control = state.0.lock().map_err(|e| e.to_string())?.control();
    control.resume()
}

#[tauri::command]
pub fn get_recording_state(state: State<'_, RecorderState>) -> String {
    let recorder = state.0.lock().unwrap();
    let state = recorder.state();
    serde_json::to_string(&state).unwrap_or_else(|_| "\"Idle\"".to_string())
}

/// Active (un-paused) time of the current recording in milliseconds.
#[tauri::command]
pub fn get_elapsed_ms(state: State<'_, RecorderState>) -> u64 {
    state.0.lock().map(|r| r.elapsed_ms()).unwrap_or(0)
}

/// Fallback for errors; the `recording-failed` event is the primary channel.
#[tauri::command]
pub fn get_last_error(state: State<'_, RecorderState>) -> Option<String> {
    let recorder = state.0.lock().unwrap();
    recorder.take_error()
}

/// Whether FFmpeg can be run; `Ok` carries its version line. Runs a
/// process, so it's async to stay off the main thread.
#[tauri::command]
pub async fn check_ffmpeg() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(crate::utils::ffmpeg::check)
        .await
        .map_err(|e| format!("FFmpeg check failed: {}", e))?
}

/// Save a PNG of `source_id` into `output_dir`. Works while idle or
/// recording (it uses its own capturer). Returns the saved path.
#[tauri::command]
pub async fn take_screenshot(source_id: String, output_dir: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        // Resolve the target on this thread: scap targets hold raw handles.
        let target = find_target(&source_id)?;
        capture_png(target, Path::new(&output_dir))
    })
    .await
    .map_err(|e| format!("Screenshot task failed: {}", e))?
    .map(|p| p.to_string_lossy().to_string())
}
