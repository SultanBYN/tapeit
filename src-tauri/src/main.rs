// Prevents an additional console window on Windows in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod capture;
mod commands;
mod encoder;
mod utils;

use capture::{RecordingState as RecState, ScreenRecorder};
use commands::{
    get_capture_sources, get_last_error, get_recording_state, pause_recording, resume_recording,
    start_recording, stop_recording, RecorderState,
};
use tauri::{Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

#[tauri::command]
fn show_overlay(app: tauri::AppHandle) -> Result<(), String> {
    // Close existing overlay if any
    if let Some(existing) = app.get_webview_window("overlay") {
        let _ = existing.close();
    }

    // Always use WebviewUrl::App — Tauri resolves to devUrl in dev mode
    // and bundled assets in production. External URLs don't get the IPC
    // bridge injected, which breaks invoke() from the overlay.
    let overlay_url = WebviewUrl::App("overlay.html".into());

    WebviewWindowBuilder::new(&app, "overlay", overlay_url)
        .title("Tapeit - Recording")
        .inner_size(280.0, 56.0)
        .resizable(false)
        .decorations(false)
        .transparent(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .position(20.0, 20.0)
        .build()
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
fn hide_overlay(app: tauri::AppHandle) -> Result<(), String> {
    if let Some(overlay) = app.get_webview_window("overlay") {
        overlay.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn minimize_main(app: tauri::AppHandle) -> Result<(), String> {
    if let Some(main_win) = app.get_webview_window("main") {
        main_win.minimize().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn restore_main(app: tauri::AppHandle) -> Result<(), String> {
    if let Some(main_win) = app.get_webview_window("main") {
        main_win.unminimize().map_err(|e| e.to_string())?;
        main_win.set_focus().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn main() {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("tapeit=info"),
    )
    .init();

    tauri::Builder::default()
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(RecorderState(std::sync::Mutex::new(ScreenRecorder::new())))
        .setup(|app| {
            use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut};

            // Ctrl+Shift+R — stop recording
            let stop_shortcut = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyR);
            let stop_handle = app.handle().clone();

            app.global_shortcut().on_shortcut(stop_shortcut, move |_app, _shortcut, _event| {
                let state = stop_handle.state::<RecorderState>();
                let recorder = state.0.lock().unwrap();
                let current = recorder.state();
                drop(recorder);

                match current {
                    RecState::Recording | RecState::Paused => {
                        log::info!("Global shortcut: stopping recording");
                        let mut recorder = state.0.lock().unwrap();
                        if let Err(e) = recorder.stop() {
                            log::error!("Shortcut stop failed: {}", e);
                            return;
                        }
                        drop(recorder);

                        // Notify frontend — state transitions to "encoding"
                        let _ = stop_handle.emit("recording-stopped", ());
                        // Close overlay and restore main window
                        if let Some(overlay) = stop_handle.get_webview_window("overlay") {
                            let _ = overlay.close();
                        }
                        if let Some(main_win) = stop_handle.get_webview_window("main") {
                            let _ = main_win.unminimize();
                            let _ = main_win.set_focus();
                        }
                    }
                    _ => {
                        log::info!("Global shortcut: not recording, ignoring");
                    }
                }
            }).map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            // Ctrl+Shift+P — toggle pause/resume
            let pause_shortcut = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::KeyP);
            let pause_handle = app.handle().clone();

            app.global_shortcut().on_shortcut(pause_shortcut, move |_app, _shortcut, _event| {
                let state = pause_handle.state::<RecorderState>();
                let recorder = state.0.lock().unwrap();
                let current = recorder.state();
                drop(recorder);

                match current {
                    RecState::Recording => {
                        log::info!("Global shortcut: pausing recording");
                        let recorder = state.0.lock().unwrap();
                        if let Err(e) = recorder.pause() {
                            log::error!("Shortcut pause failed: {}", e);
                            return;
                        }
                        let _ = pause_handle.emit("recording-paused", ());
                    }
                    RecState::Paused => {
                        log::info!("Global shortcut: resuming recording");
                        let recorder = state.0.lock().unwrap();
                        if let Err(e) = recorder.resume() {
                            log::error!("Shortcut resume failed: {}", e);
                            return;
                        }
                        let _ = pause_handle.emit("recording-resumed", ());
                    }
                    _ => {
                        log::info!("Global shortcut: not recording, ignoring pause");
                    }
                }
            }).map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            log::info!("Tapeit started (Ctrl+Shift+R=stop, Ctrl+Shift+P=pause)");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            start_recording,
            stop_recording,
            pause_recording,
            resume_recording,
            get_recording_state,
            get_last_error,
            get_capture_sources,
            show_overlay,
            hide_overlay,
            minimize_main,
            restore_main,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Tapeit");
}
