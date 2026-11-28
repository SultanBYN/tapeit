//! Normalization of `scap::frame::Frame` into a tightly packed [`RawFrame`].
//!
//! scap emits different packed-RGB layouts per platform (Windows/macOS give
//! BGRA, Linux PipeWire gives BGRx/RGBx/xBGR/RGB regardless of what we ask
//! for), and some backends hand back row-padded buffers. Everything
//! downstream (pacer, encoder) works on `RawFrame` only.

use std::sync::atomic::{AtomicBool, Ordering};

use scap::frame::Frame;

/// Packed pixel layouts we can feed straight into FFmpeg's rawvideo demuxer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Bgra,
    Bgr0,
    Rgb0,
    Xbgr,
    Rgb24,
}

impl PixelFormat {
    /// Name of this layout as understood by FFmpeg's `-pixel_format`.
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            PixelFormat::Bgra => "bgra",
            PixelFormat::Bgr0 => "bgr0",
            PixelFormat::Rgb0 => "rgb0",
            PixelFormat::Xbgr => "0bgr",
            PixelFormat::Rgb24 => "rgb24",
        }
    }

    pub fn bytes_per_pixel(self) -> usize {
        match self {
            PixelFormat::Rgb24 => 3,
            _ => 4,
        }
    }
}

/// A single captured frame with tightly packed rows (`width * height * bpp` bytes).
#[derive(Clone, Debug)]
pub struct RawFrame {
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// scap `display_time`. Units differ per platform; informational only.
    #[allow(dead_code)]
    pub timestamp_ns: u64,
}

impl RawFrame {
    /// Build a frame from a possibly row-padded buffer.
    ///
    /// If `data` is larger than the packed size and divides evenly by `height`,
    /// it is treated as row-padded with `stride = data.len() / height` and the
    /// rows are repacked. Any other surplus is treated as trailing padding and
    /// truncated.
    pub fn from_buffer(
        format: PixelFormat,
        width: u32,
        height: u32,
        mut data: Vec<u8>,
        timestamp_ns: u64,
    ) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err(format!("Invalid frame size {}x{}", width, height));
        }
        let row = width as usize * format.bytes_per_pixel();
        let rows = height as usize;
        let packed = row * rows;

        if data.len() < packed {
            return Err(format!(
                "Frame buffer too small: {} bytes for {}x{} {:?} (need {})",
                data.len(),
                width,
                height,
                format,
                packed
            ));
        }

        if data.len() > packed {
            if data.len().is_multiple_of(rows) {
                let stride = data.len() / rows;
                log_padding_once(|| {
                    format!(
                        "Repacking row-padded frames: {}x{} {:?}, stride {} > row {}",
                        width, height, format, stride, row
                    )
                });
                data = repack_rows(&data, row, stride, rows);
            } else {
                log_padding_once(|| {
                    format!(
                        "Truncating {} bytes of trailing padding from {}x{} {:?} frames",
                        data.len() - packed,
                        width,
                        height,
                        format
                    )
                });
                data.truncate(packed);
            }
        }

        Ok(Self {
            format,
            width,
            height,
            data,
            timestamp_ns,
        })
    }

    /// True if `other` has the same geometry and pixel layout as `self`.
    pub fn same_shape(&self, other: &RawFrame) -> bool {
        self.width == other.width && self.height == other.height && self.format == other.format
    }
}

impl TryFrom<Frame> for RawFrame {
    type Error = String;

    fn try_from(frame: Frame) -> Result<Self, Self::Error> {
        let (format, width, height, data, ts) = match frame {
            Frame::BGRA(f) => (PixelFormat::Bgra, f.width, f.height, f.data, f.display_time),
            Frame::BGRx(f) => (PixelFormat::Bgr0, f.width, f.height, f.data, f.display_time),
            Frame::BGR0(f) => (PixelFormat::Bgr0, f.width, f.height, f.data, f.display_time),
            Frame::RGBx(f) => (PixelFormat::Rgb0, f.width, f.height, f.data, f.display_time),
            Frame::XBGR(f) => (PixelFormat::Xbgr, f.width, f.height, f.data, f.display_time),
            Frame::RGB(f) => (PixelFormat::Rgb24, f.width, f.height, f.data, f.display_time),
            Frame::YUVFrame(_) => return Err("Unsupported frame format: YUV".into()),
        };
        let width = u32::try_from(width).map_err(|_| format!("Invalid frame width {}", width))?;
        let height =
            u32::try_from(height).map_err(|_| format!("Invalid frame height {}", height))?;
        RawFrame::from_buffer(format, width, height, data, ts)
    }
}

fn repack_rows(data: &[u8], row: usize, stride: usize, rows: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(row * rows);
    for r in data.chunks_exact(stride).take(rows) {
        out.extend_from_slice(&r[..row]);
    }
    out
}

fn log_padding_once(msg: impl FnOnce() -> String) {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        log::debug!("{}", msg());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scap::frame::{BGRAFrame, BGRFrame, BGRxFrame, RGBFrame, RGBxFrame, XBGRFrame, YUVFrame};

    #[test]
    fn ffmpeg_names_and_bpp() {
        let table = [
            (PixelFormat::Bgra, "bgra", 4),
            (PixelFormat::Bgr0, "bgr0", 4),
            (PixelFormat::Rgb0, "rgb0", 4),
            (PixelFormat::Xbgr, "0bgr", 4),
            (PixelFormat::Rgb24, "rgb24", 3),
        ];
        for (fmt, name, bpp) in table {
            assert_eq!(fmt.ffmpeg_name(), name);
            assert_eq!(fmt.bytes_per_pixel(), bpp);
        }
    }

    #[test]
    fn scap_format_mapping() {
        let d = || vec![0u8; 16]; // 2x2 @ 4 bpp
        let cases: Vec<(Frame, PixelFormat)> = vec![
            (
                Frame::BGRA(BGRAFrame { display_time: 1, width: 2, height: 2, data: d() }),
                PixelFormat::Bgra,
            ),
            (
                Frame::BGRx(BGRxFrame { display_time: 1, width: 2, height: 2, data: d() }),
                PixelFormat::Bgr0,
            ),
            (
                Frame::BGR0(BGRFrame { display_time: 1, width: 2, height: 2, data: d() }),
                PixelFormat::Bgr0,
            ),
            (
                Frame::RGBx(RGBxFrame { display_time: 1, width: 2, height: 2, data: d() }),
                PixelFormat::Rgb0,
            ),
            (
                Frame::XBGR(XBGRFrame { display_time: 1, width: 2, height: 2, data: d() }),
                PixelFormat::Xbgr,
            ),
            (
                Frame::RGB(RGBFrame { display_time: 1, width: 2, height: 2, data: vec![0; 12] }),
                PixelFormat::Rgb24,
            ),
        ];
        for (frame, expected) in cases {
            let raw = RawFrame::try_from(frame).unwrap();
            assert_eq!(raw.format, expected);
            assert_eq!((raw.width, raw.height), (2, 2));
            assert_eq!(raw.data.len(), 4 * expected.bytes_per_pixel());
            assert_eq!(raw.timestamp_ns, 1);
        }
    }

    #[test]
    fn yuv_is_rejected() {
        let frame = Frame::YUVFrame(YUVFrame {
            display_time: 0,
            width: 2,
            height: 2,
            luminance_bytes: vec![0; 4],
            luminance_stride: 2,
            chrominance_bytes: vec![0; 2],
            chrominance_stride: 2,
        });
        assert!(RawFrame::try_from(frame).is_err());
    }

    #[test]
    fn stride_repack_3x2_padded() {
        // 3x2 BGRA: row = 12 bytes, padded to a 16-byte stride.
        let mut data = Vec::new();
        for r in 0..2u8 {
            for px in 0..3u8 {
                let v = r * 10 + px;
                data.extend_from_slice(&[v, v, v, v]);
            }
            data.extend_from_slice(&[0xEE; 4]); // padding
        }
        assert_eq!(data.len(), 32);

        let raw = RawFrame::from_buffer(PixelFormat::Bgra, 3, 2, data, 0).unwrap();
        assert_eq!(raw.data.len(), 24);
        let expected: Vec<u8> = [0u8, 1, 2, 10, 11, 12]
            .iter()
            .flat_map(|&v| [v, v, v, v])
            .collect();
        assert_eq!(raw.data, expected);
    }

    #[test]
    fn packed_buffer_is_untouched() {
        let data: Vec<u8> = (0..18).collect(); // 3x2 rgb24
        let raw = RawFrame::from_buffer(PixelFormat::Rgb24, 3, 2, data.clone(), 0).unwrap();
        assert_eq!(raw.data, data);
    }

    #[test]
    fn trailing_padding_is_truncated() {
        let mut data: Vec<u8> = (0..24).collect(); // 3x2 bgra packed
        data.push(0xFF); // 25 bytes: not divisible by 2 rows
        let raw = RawFrame::from_buffer(PixelFormat::Bgra, 3, 2, data, 0).unwrap();
        assert_eq!(raw.data, (0..24).collect::<Vec<u8>>());
    }

    #[test]
    fn short_buffer_is_error() {
        assert!(RawFrame::from_buffer(PixelFormat::Bgra, 3, 2, vec![0; 20], 0).is_err());
        assert!(RawFrame::from_buffer(PixelFormat::Bgra, 0, 2, vec![], 0).is_err());
    }
}
