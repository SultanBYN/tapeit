//! Windows system audio: WASAPI loopback, i.e. a cpal input stream built on
//! the default **output** device.

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::Stream;

use super::{ChunkSink, SupportInfo, SystemAudioFormat, SystemAudioSource};
use crate::audio::capture::build_any;

#[derive(Default)]
pub struct WasapiLoopback {
    stream: Option<Stream>,
}

impl SystemAudioSource for WasapiLoopback {
    fn start(&mut self, sink: ChunkSink) -> Result<SystemAudioFormat, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("No output device for loopback")?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("Failed to get loopback config: {}", e))?;
        let (stream, sample_rate, channels) = build_any(&device, &supported, sink)?;
        self.stream = Some(stream);
        Ok(SystemAudioFormat {
            sample_rate,
            channels,
        })
    }

    fn stop(&mut self) {
        // Dropping the stream drops its callback and with it the sink.
        self.stream.take();
    }
}

impl Drop for WasapiLoopback {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn is_supported() -> SupportInfo {
    if cpal::default_host().default_output_device().is_some() {
        SupportInfo::yes()
    } else {
        SupportInfo::no("No audio output device found")
    }
}
