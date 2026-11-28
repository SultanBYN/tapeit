use std::path::PathBuf;

fn main() {
    ensure_ffmpeg_sidecar();
    tauri_build::build()
}

/// `bundle.externalBin` makes tauri-build fail when
/// `binaries/ffmpeg-<target-triple>[.exe]` is missing. The real binary is
/// fetched by `scripts/fetch-ffmpeg.*` (CI/release only). For dev builds and
/// `cargo check`/`clippy`, write an empty placeholder instead;
/// `utils::ffmpeg` ignores empty sidecars and falls back to PATH.
fn ensure_ffmpeg_sidecar() {
    let target = std::env::var("TARGET").expect("cargo sets TARGET");
    let ext = if target.contains("windows") { ".exe" } else { "" };
    let path = PathBuf::from("binaries").join(format!("ffmpeg-{target}{ext}"));
    println!("cargo:rerun-if-changed={}", path.display());

    if path.exists() {
        return;
    }
    std::fs::create_dir_all("binaries").expect("create src-tauri/binaries");
    std::fs::write(&path, b"").expect("write ffmpeg sidecar placeholder");
    println!(
        "cargo:warning=FFmpeg sidecar missing; wrote empty placeholder {} (the app will use FFmpeg from PATH). Run scripts/fetch-ffmpeg to bundle it.",
        path.display()
    );
}
