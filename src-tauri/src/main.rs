// Prevents an additional console window on Windows in release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod capture;
mod commands;
mod encoder;
mod utils;

use capture::{RecordingState as RecState, ScreenRecorder};
use commands::{
    check_ffmpeg, get_audio_capabilities, get_capture_sources, get_elapsed_ms, get_last_error,
    get_recording_state, pause_recording, resume_recording, start_recording, stop_recording,
    take_screenshot, RecorderState,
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

    let builder = WebviewWindowBuilder::new(&app, "overlay", overlay_url)
        .title("Tapeit - Recording")
        .inner_size(280.0, 56.0)
        .resizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .position(20.0, 20.0);

    // `transparent()` is gated behind Tauri's `macos-private-api` feature on
    // macOS. We pass `false` (the default) anyway, so only set it elsewhere.
    #[cfg(not(target_os = "macos"))]
    let builder = builder.transparent(false);

    builder.build().map_err(|e| e.to_string())?;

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
            use tauri_plugin_global_shortcut::{
                Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState,
            };
            let ctrl_shift = Some(Modifiers::CONTROL | Modifiers::SHIFT);

            // Ctrl+Shift+R — toggle recording. Starting needs the UI's
            // config (source, fps, audio...), so the main window starts it.
            let rec_handle = app.handle().clone();
            app.global_shortcut().on_shortcut(Shortcut::new(ctrl_shift, Code::KeyR), move |_app, _shortcut, event| {
                if event.state != ShortcutState::Pressed {
                    return;
                }
                let state = rec_handle.state::<RecorderState>();
                let current = state.0.lock().unwrap().state();

                match current {
                    RecState::Idle => {
                        log::info!("Global shortcut: requesting recording start");
                        let _ = rec_handle.emit_to("main", "shortcut-start-requested", ());
                    }
                    RecState::Recording | RecState::Paused => {
                        log::info!("Global shortcut: stopping recording");
                        let result = state.0.lock().unwrap().stop();
                        if let Err(e) = result {
                            log::error!("Shortcut stop failed: {}", e);
                            return;
                        }
                        // The capture thread emits recording-state (Encoding)
                        // and recording-saved. Close overlay, restore main.
                        if let Some(overlay) = rec_handle.get_webview_window("overlay") {
                            let _ = overlay.close();
                        }
                        if let Some(main_win) = rec_handle.get_webview_window("main") {
                            let _ = main_win.unminimize();
                            let _ = main_win.set_focus();
                        }
                    }
                    RecState::Encoding => {
                        log::info!("Global shortcut: encoding in progress, ignoring");
                    }
                }
            }).map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            // Ctrl+Shift+P — toggle pause/resume
            let pause_handle = app.handle().clone();
            app.global_shortcut().on_shortcut(Shortcut::new(ctrl_shift, Code::KeyP), move |_app, _shortcut, event| {
                if event.state != ShortcutState::Pressed {
                    return;
                }
                let state = pause_handle.state::<RecorderState>();
                let (current, control) = {
                    let recorder = state.0.lock().unwrap();
                    (recorder.state(), recorder.control())
                };

                // RecorderControl emits recording-state; the lock is released.
                let result = match current {
                    RecState::Recording => {
                        log::info!("Global shortcut: pausing recording");
                        control.pause()
                    }
                    RecState::Paused => {
                        log::info!("Global shortcut: resuming recording");
                        control.resume()
                    }
                    _ => {
                        log::info!("Global shortcut: not recording, ignoring pause");
                        Ok(())
                    }
                };
                if let Err(e) = result {
                    log::error!("Shortcut pause/resume failed: {}", e);
                }
            }).map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            // Ctrl+Shift+S — screenshot of the source selected in the main window.
            let shot_handle = app.handle().clone();
            app.global_shortcut().on_shortcut(Shortcut::new(ctrl_shift, Code::KeyS), move |_app, _shortcut, event| {
                if event.state != ShortcutState::Pressed {
                    return;
                }
                log::info!("Global shortcut: requesting screenshot");
                let _ = shot_handle.emit_to("main", "shortcut-screenshot-requested", ());
            }).map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;

            // Resolve (and log) the FFmpeg path once at startup.
            log::info!("FFmpeg path: {}", utils::ffmpeg::ffmpeg_path().display());

            log::info!("Tapeit started (Ctrl+Shift+R=record/stop, Ctrl+Shift+P=pause, Ctrl+Shift+S=screenshot)");
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            start_recording,
            stop_recording,
            pause_recording,
            resume_recording,
            get_recording_state,
            get_elapsed_ms,
            get_last_error,
            take_screenshot,
            get_capture_sources,
            get_audio_capabilities,
            check_ffmpeg,
            show_overlay,
            hide_overlay,
            minimize_main,
            restore_main,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Tapeit");
}
