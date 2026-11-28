//! One-shot PNG capture of a display or window.
//!
//! Uses its own `scap::Capturer`, independent of any running recording, so
//! it works both while idle and while recording. On Linux each capture may
//! show the PipeWire portal prompt; that is accepted for Phase 1.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use scap::capturer::{Capturer, Options, Resolution};
use scap::Target;

use super::frame::{PixelFormat, RawFrame};
use super::recorder::SendOptions;

/// How long to wait for the first frame before giving up.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(2);
/// The first frame can be stale on WGC; prefer the second if it comes quickly.
const SECOND_FRAME_TIMEOUT: Duration = Duration::from_millis(300);

/// Capture one frame of `target` and save it as
/// `<output_dir>/tapeit_YYYYMMDD_HHMMSS.png`. Returns the saved path.
pub fn capture_png(target: Target, output_dir: &Path) -> Result<PathBuf, String> {
    let frame = grab_frame(target)?;
    let rgba = to_rgba(&frame);

    std::fs::create_dir_all(output_dir)
        .map_err(|e| format!("Failed to create {:?}: {}", output_dir, e))?;
    let path = unique_path(output_dir);
    write_png(&path, frame.width, frame.height, &rgba)?;
    log::info!(
        "Screenshot saved to {:?} ({}x{} {:?})",
        path,
        frame.width,
        frame.height,
        frame.format
    );
    Ok(path)
}

/// Read a frame on a helper thread (`get_next_frame` blocks), with a timeout.
fn grab_frame(target: Target) -> Result<RawFrame, String> {
    let options = SendOptions(Options {
        fps: 30,
        show_cursor: true,
        show_highlight: false,
        target: Some(target),
        output_type: scap::frame::FrameType::BGRAFrame,
        output_resolution: Resolution::Captured,
        ..Default::default()
    });

    let (tx, rx) = mpsc::sync_channel::<Result<RawFrame, String>>(2);
    let stop = Arc::new(AtomicBool::new(false));
    let reader_stop = Arc::clone(&stop);

    std::thread::Builder::new()
        .name("tapeit-screenshot".into())
        .spawn(move || {
            let mut capturer = match Capturer::build(options.into_inner()) {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(Err(format!("Failed to build capturer: {:?}", e)));
                    return;
                }
            };
            capturer.start_capture();
            while !reader_stop.load(Ordering::Relaxed) {
                match capturer.get_next_frame() {
                    Ok(f) => {
                        if tx.send(RawFrame::try_from(f)).is_err() {
                            break; // receiver is done
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("Capture failed: {:?}", e)));
                        break;
                    }
                }
            }
            capturer.stop_capture();
        })
        .map_err(|e| format!("Failed to spawn screenshot thread: {}", e))?;

    let result = match rx.recv_timeout(FIRST_FRAME_TIMEOUT) {
        Ok(Ok(first)) => match rx.recv_timeout(SECOND_FRAME_TIMEOUT) {
            Ok(Ok(second)) => Ok(second),
            _ => Ok(first),
        },
        Ok(Err(e)) => Err(e),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err("Screenshot timed out: no frame received within 2 s".into())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err("Screenshot failed: capture ended before any frame".into())
        }
    };

    // Not joined: if the backend stalls inside get_next_frame the reader
    // exits on its own once the next frame (or error) arrives.
    stop.store(true, Ordering::Relaxed);
    drop(rx);
    result
}

/// Convert a packed frame to RGBA8. Alpha is forced opaque: capture
/// backends don't give meaningful alpha for screen content.
fn to_rgba(frame: &RawFrame) -> Vec<u8> {
    let bpp = frame.format.bytes_per_pixel();
    let mut out = Vec::with_capacity(frame.width as usize * frame.height as usize * 4);
    for px in frame.data.chunks_exact(bpp) {
        let (r, g, b) = match frame.format {
            PixelFormat::Bgra | PixelFormat::Bgr0 => (px[2], px[1], px[0]),
            PixelFormat::Rgb0 | PixelFormat::Rgb24 => (px[0], px[1], px[2]),
            PixelFormat::Xbgr => (px[3], px[2], px[1]),
        };
        out.extend_from_slice(&[r, g, b, 255]);
    }
    out
}

fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| format!("Failed to create {:?}: {}", path, e))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| format!("PNG header error: {}", e))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| format!("PNG write error: {}", e))?;
    writer
        .finish()
        .map_err(|e| format!("PNG finish error: {}", e))
}

/// `tapeit_YYYYMMDD_HHMMSS.png`, with `_2`, `_3`… if taken within the same second.
fn unique_path(dir: &Path) -> PathBuf {
    let stem = format!("tapeit_{}", chrono::Local::now().format("%Y%m%d_%H%M%S"));
    let mut path = dir.join(format!("{}.png", stem));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{}_{}.png", stem, n));
        n += 1;
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(format: PixelFormat, data: Vec<u8>) -> Vec<u8> {
        let frame = RawFrame::from_buffer(format, 1, 1, data, 0).unwrap();
        to_rgba(&frame)
    }

    // Source pixel is r=10, g=20, b=30 in every layout.
    #[test]
    fn swizzle_bgra() {
        assert_eq!(px(PixelFormat::Bgra, vec![30, 20, 10, 0]), vec![10, 20, 30, 255]);
    }

    #[test]
    fn swizzle_bgr0() {
        assert_eq!(px(PixelFormat::Bgr0, vec![30, 20, 10, 0]), vec![10, 20, 30, 255]);
    }

    #[test]
    fn swizzle_rgb0() {
        assert_eq!(px(PixelFormat::Rgb0, vec![10, 20, 30, 0]), vec![10, 20, 30, 255]);
    }

    #[test]
    fn swizzle_xbgr() {
        assert_eq!(px(PixelFormat::Xbgr, vec![0, 30, 20, 10]), vec![10, 20, 30, 255]);
    }

    #[test]
    fn swizzle_rgb24() {
        assert_eq!(px(PixelFormat::Rgb24, vec![10, 20, 30]), vec![10, 20, 30, 255]);
    }

    #[test]
    fn png_roundtrip() {
        let dir = std::env::temp_dir().join(format!("tapeit-png-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = unique_path(&dir);
        write_png(&path, 2, 1, &[1, 2, 3, 255, 4, 5, 6, 255]).unwrap();

        let decoder = png::Decoder::new(File::open(&path).unwrap());
        let mut reader = decoder.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (2, 1));
        assert_eq!(&buf[..info.buffer_size()], &[1, 2, 3, 255, 4, 5, 6, 255]);

        // A second shot in the same second must not overwrite the first.
        assert_ne!(unique_path(&dir), path);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
