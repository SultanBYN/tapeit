//! Audio capture: each source streams to its own float WAV in its native
//! sample rate and channel count. FFmpeg resamples, aligns and mixes them at
//! mux time (see `encoder::mux`).
//!
//! Threads per recording:
//! - `tapeit-audio` owns the cpal mic stream (`cpal::Stream` is `!Send`) and
//!   the platform [`SystemAudioSource`](super::system::SystemAudioSource).
//! - `tapeit-audio-writer-{mic|sys}` receives chunks and writes the WAV, so
//!   the real-time cpal callback never touches the disk or a mutex.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig, SupportedStreamConfig};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::system::{self, SystemAudioSource};
use super::wav::WavStreamWriter;

/// Bound of each source's callback → writer queue (in chunks).
const CHUNK_QUEUE: usize = 256;

/// One audio callback's worth of interleaved samples.
pub(crate) struct Chunk {
    /// When the callback delivered this buffer.
    at: Instant,
    samples: Vec<f32>,
}

/// A finished per-source WAV, ready to be muxed.
#[derive(Debug, Clone)]
pub struct AudioTrack {
    pub path: PathBuf,
    pub sample_rate: u32,
    pub channels: u16,
    /// Capture time of the first sample written, or `None` if nothing was.
    pub first_sample_at: Option<Instant>,
    /// Chunks dropped because the writer queue was full.
    pub dropped_chunks: u64,
}

#[derive(Debug, Clone, Copy)]
enum Source {
    Mic,
    System,
}

impl Source {
    fn tag(self) -> &'static str {
        match self {
            Source::Mic => "mic",
            Source::System => "sys",
        }
    }
}

/// Handle to a running audio capture session. `Send`: the streams live on the
/// `tapeit-audio` thread, this only holds a flag and join handles.
pub struct AudioHandle {
    stop_flag: Arc<AtomicBool>,
    audio_thread: Option<JoinHandle<()>>,
    writers: Vec<JoinHandle<AudioTrack>>,
}

impl AudioHandle {
    /// Stop all streams, wait for the writers to drain, and finalize the WAVs.
    pub fn stop_and_finalize(mut self) -> Vec<AudioTrack> {
        self.stop_flag.store(true, Ordering::Relaxed);
        // Joining the audio thread drops the streams, which drops each
        // callback's sender and lets the writer threads see the end.
        if let Some(t) = self.audio_thread.take() {
            if t.join().is_err() {
                log::error!("Audio thread panicked");
            }
        }
        std::mem::take(&mut self.writers)
            .into_iter()
            .filter_map(|w| match w.join() {
                Ok(track) => Some(track),
                Err(_) => {
                    log::error!("Audio writer thread panicked");
                    None
                }
            })
            .collect()
    }
}

impl Drop for AudioHandle {
    fn drop(&mut self) {
        // Never leave streams running if the handle is dropped without finalizing.
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

/// Start the requested sources. Temp WAVs go to
/// `<temp_dir>/<stem>.{mic|sys}.tmp.wav`. A source that fails is logged and
/// skipped; this only errors when no source could be started.
pub fn start_audio_capture(
    record_mic: bool,
    record_system: bool,
    is_paused: Arc<AtomicBool>,
    temp_dir: &Path,
    stem: &str,
) -> Result<AudioHandle, String> {
    let mut sources = Vec::new();
    if record_system {
        sources.push(Source::System);
    }
    if record_mic {
        sources.push(Source::Mic);
    }
    if sources.is_empty() {
        return Err("No audio sources requested".into());
    }
    let sources: Vec<(Source, PathBuf)> = sources
        .into_iter()
        .map(|s| (s, temp_dir.join(format!("{}.{}.tmp.wav", stem, s.tag()))))
        .collect();

    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop_flag);
    let (ready_tx, ready_rx) = mpsc::channel::<Vec<JoinHandle<AudioTrack>>>();

    let audio_thread = std::thread::Builder::new()
        .name("tapeit-audio".into())
        .spawn(move || {
            let host = cpal::default_host();
            let mut live: Vec<LiveSource> = Vec::new();
            let mut writers = Vec::new();

            for (source, path) in sources {
                match start_source(&host, source, path, &is_paused) {
                    Ok((stream, writer)) => {
                        live.push(stream);
                        writers.push(writer);
                    }
                    Err(e) => log::error!("{} audio capture FAILED: {}", source.tag(), e),
                }
            }

            let started = !live.is_empty();
            let _ = ready_tx.send(writers);
            if !started {
                return;
            }

            while !thread_stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
            // Stopping each source drops its sender, which ends its writer.
            for source in live {
                source.shutdown();
            }
            log::info!("Audio streams stopped");
        })
        .map_err(|e| format!("Failed to spawn audio thread: {}", e))?;

    let writers = ready_rx
        .recv()
        .map_err(|_| "Audio thread exited before starting".to_string())?;
    if writers.is_empty() {
        let _ = audio_thread.join();
        return Err("No audio source could be started".into());
    }

    Ok(AudioHandle {
        stop_flag,
        audio_thread: Some(audio_thread),
        writers,
    })
}

/// A running capture that must stay alive on the `tapeit-audio` thread.
enum LiveSource {
    Cpal(Stream),
    System(Box<dyn SystemAudioSource>),
}

impl LiveSource {
    fn shutdown(self) {
        match self {
            LiveSource::Cpal(stream) => drop(stream),
            LiveSource::System(mut src) => src.stop(),
        }
    }
}

/// Open one source's stream and its WAV writer thread.
fn start_source(
    host: &cpal::Host,
    source: Source,
    path: PathBuf,
    is_paused: &Arc<AtomicBool>,
) -> Result<(LiveSource, JoinHandle<AudioTrack>), String> {
    let (tx, rx) = mpsc::sync_channel::<Chunk>(CHUNK_QUEUE);
    let dropped = Arc::new(AtomicU64::new(0));
    let sink = ChunkSink {
        tx,
        paused: Arc::clone(is_paused),
        dropped: Arc::clone(&dropped),
    };

    let (live, sample_rate, channels) = match source {
        Source::Mic => {
            let (stream, rate, ch) = start_mic(host, sink)?;
            (LiveSource::Cpal(stream), rate, ch)
        }
        Source::System => {
            let mut src = system::create()?;
            let format = src.start(sink)?;
            (LiveSource::System(src), format.sample_rate, format.channels)
        }
    };

    let writer = WavStreamWriter::create(&path, sample_rate, channels)
        .map_err(|e| format!("Failed to create {:?}: {}", path, e))
        .and_then(|wav| {
            std::thread::Builder::new()
                .name(format!("tapeit-audio-writer-{}", source.tag()))
                .spawn(move || run_writer(rx, wav, path, sample_rate, channels, dropped))
                .map_err(|e| format!("Failed to spawn audio writer thread: {}", e))
        });
    let writer = match writer {
        Ok(w) => w,
        Err(e) => {
            live.shutdown();
            return Err(e);
        }
    };

    log::info!(
        "{} audio capture started: {} Hz, {} ch",
        source.tag(),
        sample_rate,
        channels
    );
    Ok((live, writer))
}

/// Writer thread body: drain chunks until every sender is gone, then finalize.
fn run_writer(
    rx: Receiver<Chunk>,
    mut wav: WavStreamWriter,
    path: PathBuf,
    sample_rate: u32,
    channels: u16,
    dropped: Arc<AtomicU64>,
) -> AudioTrack {
    let mut first_sample_at = None;
    let mut write_failed = false;

    for chunk in rx {
        if first_sample_at.is_none() {
            // The callback fires once the buffer is full, so its first sample
            // was captured one buffer-length earlier.
            let frames = chunk.samples.len() as f64 / channels.max(1) as f64;
            let buffer_len = Duration::from_secs_f64(frames / sample_rate.max(1) as f64);
            first_sample_at = Some(chunk.at.checked_sub(buffer_len).unwrap_or(chunk.at));
        }
        if write_failed {
            continue; // keep draining so the callback never backs up
        }
        if let Err(e) = wav.write_f32(&chunk.samples) {
            log::error!("Failed to write {:?}: {}", path, e);
            write_failed = true;
        }
    }

    let data_bytes = wav.data_bytes();
    if let Err(e) = wav.finalize() {
        log::error!("Failed to finalize {:?}: {}", path, e);
    }
    let dropped_chunks = dropped.load(Ordering::Relaxed);
    if dropped_chunks > 0 {
        log::warn!("{:?}: dropped {} audio chunks (writer too slow)", path, dropped_chunks);
    }
    log::info!("Audio track {:?}: {} bytes", path, data_bytes);

    AudioTrack {
        path,
        sample_rate,
        channels,
        first_sample_at: if data_bytes > 0 { first_sample_at } else { None },
        dropped_chunks,
    }
}

/// What a capture callback needs to hand samples to its writer. Dropping the
/// last `ChunkSink` of a source ends that source's writer thread.
pub struct ChunkSink {
    tx: SyncSender<Chunk>,
    paused: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
}

impl ChunkSink {
    /// True while the recording is paused; callers can skip converting data.
    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    /// Queue interleaved samples for the writer. Never blocks: when the
    /// writer lags the chunk is dropped and counted. Ignored while paused.
    pub(crate) fn push(&self, samples: Vec<f32>) {
        if samples.is_empty() || self.is_paused() {
            return;
        }
        let chunk = Chunk {
            at: Instant::now(),
            samples,
        };
        if self.tx.try_send(chunk).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn start_mic(host: &cpal::Host, sink: ChunkSink) -> Result<(Stream, u32, u16), String> {
    let device = host
        .default_input_device()
        .ok_or("No input device available")?;
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Failed to get mic config: {}", e))?;
    build_any(&device, &supported, sink)
}

/// Build and start an input stream in the device's native sample format.
/// Returns the stream with its sample rate and channel count.
pub(crate) fn build_any(
    device: &cpal::Device,
    supported: &SupportedStreamConfig,
    sink: ChunkSink,
) -> Result<(Stream, u32, u16), String> {
    let config: StreamConfig = supported.config();
    let stream = match supported.sample_format() {
        SampleFormat::I8 => build_input::<i8>(device, &config, sink),
        SampleFormat::I16 => build_input::<i16>(device, &config, sink),
        SampleFormat::I32 => build_input::<i32>(device, &config, sink),
        SampleFormat::I64 => build_input::<i64>(device, &config, sink),
        SampleFormat::U8 => build_input::<u8>(device, &config, sink),
        SampleFormat::U16 => build_input::<u16>(device, &config, sink),
        SampleFormat::U32 => build_input::<u32>(device, &config, sink),
        SampleFormat::U64 => build_input::<u64>(device, &config, sink),
        SampleFormat::F32 => build_input::<f32>(device, &config, sink),
        SampleFormat::F64 => build_input::<f64>(device, &config, sink),
        other => Err(format!("Unsupported sample format: {:?}", other)),
    }?;
    Ok((stream, config.sample_rate.0, config.channels))
}

fn build_input<T>(device: &cpal::Device, config: &StreamConfig, sink: ChunkSink) -> Result<Stream, String>
where
    T: SizedSample + Sample + 'static,
    f32: FromSample<T>,
{
    let stream = device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                if data.is_empty() || sink.is_paused() {
                    return;
                }
                // Real-time thread: `push` never blocks.
                sink.push(data.iter().map(|&s| f32::from_sample(s)).collect());
            },
            |err| log::error!("Audio stream error: {}", err),
            None,
        )
        .map_err(|e| format!("Failed to build stream: {}", e))?;

    stream
        .play()
        .map_err(|e| format!("Failed to start audio stream: {}", e))?;
    Ok(stream)
}
