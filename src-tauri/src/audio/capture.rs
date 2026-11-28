use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Collected audio data ready for encoding.
pub struct AudioData {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
}

impl AudioData {
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }
}

/// Handle to a running audio capture session.
/// Audio streams run on a dedicated thread (since cpal Stream is !Send).
/// System and mic audio use **separate buffers** to avoid interleaved chunks.
pub struct AudioHandle {
    system_samples: Option<Arc<Mutex<Vec<f32>>>>,
    mic_samples: Option<Arc<Mutex<Vec<f32>>>>,
    sample_rate: u32,
    channels: u16,
    /// Signals the audio thread to stop
    stop_flag: Arc<AtomicBool>,
    /// When audio capture started (for sync with video)
    start_instant: Instant,
}

impl AudioHandle {
    pub fn system_samples(&self) -> Option<Arc<Mutex<Vec<f32>>>> {
        self.system_samples.as_ref().map(Arc::clone)
    }

    pub fn mic_samples(&self) -> Option<Arc<Mutex<Vec<f32>>>> {
        self.mic_samples.as_ref().map(Arc::clone)
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u16 {
        self.channels
    }

    pub fn start_instant(&self) -> Instant {
        self.start_instant
    }

    /// Signal the audio thread to stop. Streams will be dropped on their thread.
    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

/// Mix two audio buffers by summing corresponding samples.
/// If lengths differ, the shorter buffer is zero-padded.
/// Optionally trims `trim_samples` from the start (for audio/video sync).
pub fn mix_and_trim(
    system: &[f32],
    mic: &[f32],
    trim_samples: usize,
) -> Vec<f32> {
    let max_len = system.len().max(mic.len());
    if max_len == 0 {
        return Vec::new();
    }

    let start = trim_samples.min(max_len);
    let mut mixed = Vec::with_capacity(max_len - start);

    for i in start..max_len {
        let s = if i < system.len() { system[i] } else { 0.0 };
        let m = if i < mic.len() { mic[i] } else { 0.0 };
        mixed.push((s + m).clamp(-1.0, 1.0));
    }

    mixed
}

// AudioHandle only contains Arc types and atomics — all Send+Sync
// (the actual Stream lives on the audio thread, not here)

/// Start audio capture on a dedicated thread.
/// Returns an AudioHandle that can be stored in Send+Sync contexts.
pub fn start_audio_capture(
    record_mic: bool,
    record_system: bool,
    is_paused: Arc<AtomicBool>,
) -> Result<AudioHandle, String> {
    let system_samples: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let mic_samples: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let stop_flag = Arc::new(AtomicBool::new(false));

    // We need to probe the audio config before spawning the thread
    // so we can return it in the handle. Probe on the current thread.
    let host = cpal::default_host();
    let (sample_rate, channels) = probe_audio_config(&host, record_system)?;

    let sys_clone = Arc::clone(&system_samples);
    let mic_clone = Arc::clone(&mic_samples);
    let stop_clone = Arc::clone(&stop_flag);
    let is_paused_clone = Arc::clone(&is_paused);
    let sys_for_log = Arc::clone(&system_samples);
    let mic_for_log = Arc::clone(&mic_samples);

    let record_mic_flag = record_mic;
    let record_system_flag = record_system;

    std::thread::Builder::new()
        .name("tapeit-audio".into())
        .spawn(move || {
            let host = cpal::default_host();
            let mut streams: Vec<Stream> = Vec::new();

            if record_system_flag {
                match build_system_audio_stream(&host, &sys_clone, &is_paused_clone) {
                    Ok(stream) => {
                        streams.push(stream);
                        log::info!("System audio capture started");
                    }
                    Err(e) => log::error!("System audio capture FAILED: {}", e),
                }
            }

            if record_mic_flag {
                match build_mic_stream(&host, &mic_clone, &is_paused_clone) {
                    Ok(stream) => {
                        streams.push(stream);
                        log::info!("Microphone capture started");
                    }
                    Err(e) => log::error!("Microphone capture FAILED: {}", e),
                }
            }

            // Log sample count periodically to confirm audio is flowing
            let mut log_counter = 0u32;
            while !stop_clone.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(50));
                log_counter += 1;
                if log_counter.is_multiple_of(40) {
                    let sys_count = sys_for_log.lock().unwrap().len();
                    let mic_count = mic_for_log.lock().unwrap().len();
                    log::info!("Audio samples - system: {}, mic: {}", sys_count, mic_count);
                }
            }

            // Streams dropped here, stopping capture
            drop(streams);
            log::info!("Audio thread stopped");
        })
        .map_err(|e| format!("Failed to spawn audio thread: {}", e))?;

    let start_instant = Instant::now();

    Ok(AudioHandle {
        system_samples: if record_system { Some(system_samples) } else { None },
        mic_samples: if record_mic { Some(mic_samples) } else { None },
        sample_rate,
        channels,
        stop_flag,
        start_instant,
    })
}

/// Probe audio config to get sample rate and channels without creating streams.
fn probe_audio_config(host: &cpal::Host, use_output: bool) -> Result<(u32, u16), String> {
    #[cfg(target_os = "windows")]
    if use_output {
        let device = host
            .default_output_device()
            .ok_or("No output device for loopback")?;
        let config = device
            .default_output_config()
            .map_err(|e| format!("Failed to get output config: {}", e))?;
        let sc: StreamConfig = config.into();
        return Ok((sc.sample_rate.0, sc.channels));
    }
    // Loopback only exists on Windows; elsewhere both sources probe the input.
    #[cfg(not(target_os = "windows"))]
    let _ = use_output;

    let device = host
        .default_input_device()
        .ok_or("No input device available")?;
    let config = device
        .default_input_config()
        .map_err(|e| format!("Failed to get input config: {}", e))?;
    let sc: StreamConfig = config.into();
    Ok((sc.sample_rate.0, sc.channels))
}

fn build_mic_stream(
    host: &cpal::Host,
    samples: &Arc<Mutex<Vec<f32>>>,
    is_paused: &Arc<AtomicBool>,
) -> Result<Stream, String> {
    let device = host
        .default_input_device()
        .ok_or("No input device available")?;
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Failed to get mic config: {}", e))?;
    let config: StreamConfig = supported.clone().into();
    build_stream(&device, &config, supported.sample_format(), samples, is_paused)
}

fn build_system_audio_stream(
    host: &cpal::Host,
    samples: &Arc<Mutex<Vec<f32>>>,
    is_paused: &Arc<AtomicBool>,
) -> Result<Stream, String> {
    #[cfg(target_os = "windows")]
    {
        // WASAPI loopback: use output device with its output config
        let device = host
            .default_output_device()
            .ok_or("No output device for loopback")?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("Failed to get loopback config: {}", e))?;
        let config: StreamConfig = supported.clone().into();
        build_stream(&device, &config, supported.sample_format(), samples, is_paused)
    }

    #[cfg(not(target_os = "windows"))]
    {
        // On macOS/Linux, fall back to default input (user must configure virtual audio routing)
        build_mic_stream(host, samples, is_paused)
    }
}

fn build_stream(
    device: &cpal::Device,
    config: &StreamConfig,
    sample_format: SampleFormat,
    samples: &Arc<Mutex<Vec<f32>>>,
    is_paused: &Arc<AtomicBool>,
) -> Result<Stream, String> {
    let samples = Arc::clone(samples);
    let is_paused = Arc::clone(is_paused);

    let stream = match sample_format {
        SampleFormat::F32 => device
            .build_input_stream(
                config,
                move |data: &[f32], _| {
                    if !is_paused.load(Ordering::Relaxed) {
                        samples.lock().unwrap().extend_from_slice(data);
                    }
                },
                |err| log::error!("Audio stream error: {}", err),
                None,
            )
            .map_err(|e| format!("Failed to build stream: {}", e))?,
        SampleFormat::I16 => {
            let samples = Arc::clone(&samples);
            let is_paused = Arc::clone(&is_paused);
            device
                .build_input_stream(
                    config,
                    move |data: &[i16], _| {
                        if !is_paused.load(Ordering::Relaxed) {
                            let float_samples: Vec<f32> =
                                data.iter().map(|&s| s as f32 / i16::MAX as f32).collect();
                            samples.lock().unwrap().extend_from_slice(&float_samples);
                        }
                    },
                    |err| log::error!("Audio stream error: {}", err),
                    None,
                )
                .map_err(|e| format!("Failed to build stream: {}", e))?
        }
        _ => return Err(format!("Unsupported sample format: {:?}", sample_format)),
    };

    stream
        .play()
        .map_err(|e| format!("Failed to start audio stream: {}", e))?;

    Ok(stream)
}
