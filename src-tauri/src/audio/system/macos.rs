//! macOS system audio via ScreenCaptureKit (macOS 13+).
//!
//! This is a second `SCStream` next to scap's video stream; macOS allows
//! several per process. SCK requires a video configuration, so the stream is
//! sized 2×2 at 1 fps and only an audio output is attached.
//!
//! The output handler is registered through `screencapturekit-sys` rather
//! than the high-level `StreamOutput` trait: the high-level wrapper builds a
//! `CMSampleBuffer` that reads video frame-info attachments, which panics on
//! buffers without them. A panic inside this Obj-C callback aborts the app.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use screencapturekit::sc_stream_configuration::SCStreamConfiguration;
use screencapturekit_sys::{
    cm_sample_buffer_ref::CMSampleBufferRef,
    content_filter::{UnsafeContentFilter, UnsafeInitParams},
    os_types::base::{CMTime, CMTIME_FLAGS_VALID},
    os_types::rc::Id,
    shareable_content::UnsafeSCShareableContent,
    stream::UnsafeSCStream,
    stream_configuration::UnsafeStreamConfigurationRef,
    stream_error_handler::UnsafeSCStreamError,
    stream_output_handler::UnsafeSCStreamOutput,
};

use super::{interleave_f32_buffers, ChunkSink, SupportInfo, SystemAudioFormat, SystemAudioSource};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u16 = 2;
const MIN_MAJOR_VERSION: u32 = 13;
/// `SCStreamOutputType.audio`.
const OUTPUT_TYPE_AUDIO: u8 = 1;

/// The sink is shared with the SCK callback. screencapturekit never drops
/// output handlers (they live in a static map), so `stop` must take the sink
/// out explicitly for the writer thread to see the end of the stream.
type SharedSink = Arc<Mutex<Option<ChunkSink>>>;

#[derive(Default)]
pub struct ScreenCaptureKitAudio {
    stream: Option<Id<UnsafeSCStream>>,
    sink: SharedSink,
}

struct AudioOutput {
    sink: SharedSink,
}

impl AudioOutput {
    fn handle(&self, sample: &CMSampleBufferRef) {
        // SCK's callback queue is not a real-time thread, but `push` uses
        // `try_send` anyway; the lock is only contended once, by `stop`.
        let Ok(guard) = self.sink.lock() else { return };
        let Some(sink) = guard.as_ref() else { return };
        if sink.is_paused() {
            return;
        }
        // Usually non-interleaved float32: one buffer per channel.
        let buffers = sample.get_av_audio_buffer_list();
        let planes: Vec<&[u8]> = buffers.iter().map(|b| b.data.as_slice()).collect();
        sink.push(interleave_f32_buffers(&planes));
    }
}

impl UnsafeSCStreamOutput for AudioOutput {
    fn did_output_sample_buffer(&self, sample: Id<CMSampleBufferRef>, of_type: u8) {
        if of_type != OUTPUT_TYPE_AUDIO {
            return;
        }
        // The binding panics on a CoreMedia error; never unwind into Obj-C.
        if catch_unwind(AssertUnwindSafe(|| self.handle(&sample))).is_err() {
            log::warn!("SCK: dropped an unreadable audio buffer");
        }
    }
}

struct ErrorLogger;

impl UnsafeSCStreamError for ErrorLogger {
    fn handle_error(&self) {
        log::error!("ScreenCaptureKit audio stream error");
    }
}

impl SystemAudioSource for ScreenCaptureKitAudio {
    fn start(&mut self, sink: ChunkSink) -> Result<SystemAudioFormat, String> {
        let support = is_supported();
        if !support.supported {
            return Err(support.reason.unwrap_or_else(|| "Unsupported".into()));
        }

        let content = UnsafeSCShareableContent::get()
            .map_err(|e| format!("Failed to get shareable content: {}", e))?;
        let display = content
            .displays()
            .into_iter()
            .next()
            .ok_or("No display available for ScreenCaptureKit audio")?;
        let filter = UnsafeContentFilter::init(UnsafeInitParams::Display(display));

        let config: Id<UnsafeStreamConfigurationRef> = SCStreamConfiguration {
            width: 2,
            height: 2,
            captures_audio: true,
            excludes_current_process_audio: true,
            sample_rate: SAMPLE_RATE,
            channel_count: CHANNELS as u32,
            // Video output is discarded; ask for as little of it as possible.
            minimum_frame_interval: CMTime {
                value: 1,
                timescale: 1,
                flags: CMTIME_FLAGS_VALID,
                epoch: 0,
            },
            queue_depth: 3,
            ..Default::default()
        }
        .into();

        *self.sink.lock().map_err(|_| "Audio sink lock poisoned")? = Some(sink);

        let stream = UnsafeSCStream::init(filter, config, ErrorLogger);
        stream.add_stream_output(
            AudioOutput {
                sink: Arc::clone(&self.sink),
            },
            OUTPUT_TYPE_AUDIO,
        );
        if let Err(e) = stream.start_capture() {
            self.take_sink();
            return Err(format!("Failed to start ScreenCaptureKit audio: {}", e));
        }
        self.stream = Some(stream);

        Ok(SystemAudioFormat {
            sample_rate: SAMPLE_RATE,
            channels: CHANNELS,
        })
    }

    fn stop(&mut self) {
        if let Some(stream) = self.stream.take() {
            if let Err(e) = stream.stop_capture() {
                log::warn!("Failed to stop ScreenCaptureKit audio: {}", e);
            }
        }
        self.take_sink();
    }
}

impl ScreenCaptureKitAudio {
    fn take_sink(&self) {
        let mut guard = match self.sink.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.take();
    }
}

impl Drop for ScreenCaptureKitAudio {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Major macOS version from `sysctl kern.osproductversion` (e.g. "14.5" → 14).
fn macos_major_version() -> Option<u32> {
    let out = std::process::Command::new("sysctl")
        .args(["-n", "kern.osproductversion"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .split('.')
        .next()?
        .parse()
        .ok()
}

pub fn is_supported() -> SupportInfo {
    match macos_major_version() {
        Some(v) if v >= MIN_MAJOR_VERSION => {}
        Some(_) => return SupportInfo::no("Requires macOS 13+"),
        // Can't tell; let `start` find out rather than hide the feature.
        None => log::warn!("Could not determine the macOS version"),
    }
    if !scap::has_permission() {
        return SupportInfo::no("Grant Screen Recording permission");
    }
    SupportInfo::yes()
}
