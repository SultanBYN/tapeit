//! System ("what you hear") audio capture, one backend per OS:
//!
//! - Windows: cpal WASAPI loopback on the default output device.
//! - macOS 13+: ScreenCaptureKit audio (`captures_audio`).
//! - Linux: PulseAudio monitor source (also works on PipeWire via pipewire-pulse).
//!
//! On any other OS, [`create`] errors and [`is_supported`] reports `false`.
//! A backend never falls back to recording the microphone.

use serde::Serialize;

pub(crate) use super::capture::ChunkSink;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

/// Native format of the chunks a source delivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemAudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

/// A platform system-audio capture. Lives on the `tapeit-audio` thread, so it
/// need not be `Send`.
pub trait SystemAudioSource {
    /// Begin delivering interleaved f32 chunks to `sink`. Must not block the
    /// caller. The sink stamps capture time, honors pause, and drops (and
    /// counts) chunks rather than blocking when the writer lags.
    fn start(&mut self, sink: ChunkSink) -> Result<SystemAudioFormat, String>;

    /// Stop capturing and release the sink, which ends the writer thread.
    /// Must be idempotent.
    fn stop(&mut self);
}

/// Whether a capability is available, with a user-facing reason when not.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SupportInfo {
    pub supported: bool,
    pub reason: Option<String>,
}

impl SupportInfo {
    pub fn yes() -> Self {
        Self {
            supported: true,
            reason: None,
        }
    }

    pub fn no(reason: impl Into<String>) -> Self {
        Self {
            supported: false,
            reason: Some(reason.into()),
        }
    }
}

/// Create this OS's system-audio source.
pub fn create() -> Result<Box<dyn SystemAudioSource>, String> {
    #[cfg(target_os = "windows")]
    {
        Ok(Box::<windows::WasapiLoopback>::default())
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Box::<macos::ScreenCaptureKitAudio>::default())
    }
    #[cfg(target_os = "linux")]
    {
        Ok(Box::<linux::PulseMonitor>::default())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Err("System audio capture is not supported on this OS".into())
    }
}

/// Whether system audio can be captured right now, for the UI.
pub fn is_supported() -> SupportInfo {
    #[cfg(target_os = "windows")]
    {
        windows::is_supported()
    }
    #[cfg(target_os = "macos")]
    {
        macos::is_supported()
    }
    #[cfg(target_os = "linux")]
    {
        linux::is_supported()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        SupportInfo::no("System audio is not supported on this OS")
    }
}

/// Convert native-endian f32 audio buffers to interleaved samples.
///
/// One buffer is taken as already interleaved. Several buffers are taken as
/// planar (one per channel) and interleaved; a trailing partial sample or a
/// shorter plane truncates to the shortest plane.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn interleave_f32_buffers(buffers: &[&[u8]]) -> Vec<f32> {
    fn to_f32(bytes: &[u8]) -> impl Iterator<Item = f32> + '_ {
        bytes
            .chunks_exact(4)
            .map(|b| f32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
    }

    match buffers {
        [] => Vec::new(),
        [single] => to_f32(single).collect(),
        planes => {
            let frames = planes.iter().map(|p| p.len() / 4).min().unwrap_or(0);
            let mut out = Vec::with_capacity(frames * planes.len());
            let mut iters: Vec<_> = planes.iter().map(|p| to_f32(p)).collect();
            for _ in 0..frames {
                for it in iters.iter_mut() {
                    // `frames` is the shortest plane, so every iterator has a sample.
                    out.push(it.next().unwrap_or(0.0));
                }
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(samples: &[f32]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_ne_bytes()).collect()
    }

    #[test]
    fn single_buffer_passes_through() {
        let b = bytes(&[0.1, -0.2, 0.3, -0.4]);
        assert_eq!(interleave_f32_buffers(&[&b]), vec![0.1, -0.2, 0.3, -0.4]);
    }

    #[test]
    fn planar_stereo_is_interleaved() {
        let l = bytes(&[1.0, 2.0, 3.0]);
        let r = bytes(&[-1.0, -2.0, -3.0]);
        assert_eq!(
            interleave_f32_buffers(&[&l, &r]),
            vec![1.0, -1.0, 2.0, -2.0, 3.0, -3.0]
        );
    }

    #[test]
    fn uneven_planes_truncate_to_shortest() {
        let l = bytes(&[1.0, 2.0, 3.0]);
        let mut r = bytes(&[-1.0, -2.0]);
        r.push(0xFF); // partial sample is ignored
        assert_eq!(interleave_f32_buffers(&[&l, &r]), vec![1.0, -1.0, 2.0, -2.0]);
    }

    #[test]
    fn empty_input() {
        assert!(interleave_f32_buffers(&[]).is_empty());
    }

    #[test]
    fn support_info_serializes() {
        let json = serde_json::to_string(&SupportInfo::no("nope")).unwrap();
        assert_eq!(json, r#"{"supported":false,"reason":"nope"}"#);
    }
}
