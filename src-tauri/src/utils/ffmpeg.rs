//! Locates the FFmpeg binary and builds `Command`s for it.
//!
//! Lookup order (first hit wins, resolved once):
//! 1. Tauri sidecar: `ffmpeg[.exe]` next to the current executable. Tauri
//!    installs `bundle.externalBin` there without the target-triple suffix.
//! 2. `TAPEIT_FFMPEG` environment variable.
//! 3. Well-known install locations (macOS GUI apps don't inherit the shell
//!    PATH, so Homebrew's `/opt/homebrew/bin` is otherwise invisible).
//! 4. `ffmpeg` on PATH.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

#[cfg(windows)]
const EXE_NAME: &str = "ffmpeg.exe";
#[cfg(not(windows))]
const EXE_NAME: &str = "ffmpeg";

#[cfg(target_os = "macos")]
const KNOWN_PATHS: &[&str] = &["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"];
#[cfg(target_os = "linux")]
const KNOWN_PATHS: &[&str] = &["/usr/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/snap/bin/ffmpeg"];
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
const KNOWN_PATHS: &[&str] = &[];

/// Windows `CREATE_NO_WINDOW`: no console flash per spawn in release builds.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static FFMPEG_PATH: OnceLock<PathBuf> = OnceLock::new();

/// A usable binary: exists and is non-empty. `build.rs` writes an empty
/// placeholder sidecar in dev so `tauri-build` doesn't fail; skip it.
fn is_usable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() > 0)
}

fn sidecar_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join(EXE_NAME))
}

fn resolve() -> PathBuf {
    if let Some(p) = sidecar_path().filter(|p| is_usable(p)) {
        log::info!("FFmpeg: using bundled sidecar {:?}", p);
        return p;
    }
    if let Some(p) = std::env::var_os("TAPEIT_FFMPEG").map(PathBuf::from) {
        if is_usable(&p) {
            log::info!("FFmpeg: using TAPEIT_FFMPEG {:?}", p);
            return p;
        }
        log::warn!("FFmpeg: TAPEIT_FFMPEG={:?} is not a usable file, ignoring", p);
    }
    if let Some(p) = KNOWN_PATHS.iter().map(PathBuf::from).find(|p| is_usable(p)) {
        log::info!("FFmpeg: using {:?}", p);
        return p;
    }
    log::info!("FFmpeg: falling back to `{}` on PATH", EXE_NAME);
    PathBuf::from(EXE_NAME)
}

/// Path of the FFmpeg binary, resolved on first use.
pub fn ffmpeg_path() -> &'static Path {
    FFMPEG_PATH.get_or_init(resolve)
}

/// `Command::new(ffmpeg_path())`, with no console window on Windows.
pub fn ffmpeg_command() -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(ffmpeg_path());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Runs `ffmpeg -version`; returns its first line (e.g. "ffmpeg version 6.1.1 ...").
pub fn check() -> Result<String, String> {
    let path = ffmpeg_path();
    let out = ffmpeg_command()
        .arg("-version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("FFmpeg not found ({}): {}", path.display(), e))?;
    if !out.status.success() {
        return Err(format!(
            "FFmpeg at {} exited with {}",
            path.display(),
            out.status
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(stdout.lines().next().unwrap_or("ffmpeg").trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_placeholder_is_not_usable() {
        let dir = std::env::temp_dir().join(format!("tapeit-ffmpeg-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let empty = dir.join("empty");
        std::fs::write(&empty, b"").unwrap();
        let full = dir.join("full");
        std::fs::write(&full, b"x").unwrap();

        assert!(!is_usable(&empty));
        assert!(is_usable(&full));
        assert!(!is_usable(&dir));
        assert!(!is_usable(&dir.join("missing")));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
