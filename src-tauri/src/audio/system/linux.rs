//! Linux system audio: record the PulseAudio default sink's monitor source.
//! Works on PulseAudio and on PipeWire through pipewire-pulse.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;

use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::Direction;
use libpulse_simple_binding::Simple;

use super::{ChunkSink, SupportInfo, SystemAudioFormat, SystemAudioSource};

const DEVICE: &str = "@DEFAULT_MONITOR@";
const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u8 = 2;
/// Samples (all channels) per 10 ms read.
const CHUNK_SAMPLES: usize = (SAMPLE_RATE as usize / 100) * CHANNELS as usize;

fn spec() -> Spec {
    Spec {
        format: Format::F32le,
        channels: CHANNELS,
        rate: SAMPLE_RATE,
    }
}

fn open() -> Result<Simple, String> {
    Simple::new(
        None,
        "Tapeit",
        Direction::Record,
        Some(DEVICE),
        "System audio",
        &spec(),
        None,
        None,
    )
    .map_err(|e| format!("Failed to open PulseAudio monitor: {}", e))
}

#[derive(Default)]
pub struct PulseMonitor {
    stop_flag: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

impl SystemAudioSource for PulseMonitor {
    fn start(&mut self, sink: ChunkSink) -> Result<SystemAudioFormat, String> {
        self.stop_flag.store(false, Ordering::Relaxed);
        let stop = Arc::clone(&self.stop_flag);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        // The connection is opened on the reader thread, so `Simple` never
        // has to cross threads; the thread owns (and finally drops) the sink.
        let reader = std::thread::Builder::new()
            .name("tapeit-pulse-reader".into())
            .spawn(move || {
                let pa = match open() {
                    Ok(pa) => {
                        let _ = ready_tx.send(Ok(()));
                        pa
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let mut buf = vec![0u8; CHUNK_SAMPLES * 4];
                while !stop.load(Ordering::Relaxed) {
                    // Blocks for ~10 ms, so `stop` is noticed promptly.
                    if let Err(e) = pa.read(&mut buf) {
                        log::error!("PulseAudio read failed: {}", e);
                        break;
                    }
                    if sink.is_paused() {
                        continue;
                    }
                    let samples = buf
                        .chunks_exact(4)
                        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                        .collect();
                    sink.push(samples);
                }
                drop(sink);
                log::info!("PulseAudio reader stopped");
            })
            .map_err(|e| format!("Failed to spawn PulseAudio reader thread: {}", e))?;

        match ready_rx.recv() {
            Ok(Ok(())) => {
                self.reader = Some(reader);
                Ok(SystemAudioFormat {
                    sample_rate: SAMPLE_RATE,
                    channels: CHANNELS as u16,
                })
            }
            Ok(Err(e)) => {
                let _ = reader.join();
                Err(e)
            }
            Err(_) => {
                let _ = reader.join();
                Err("PulseAudio reader exited before starting".into())
            }
        }
    }

    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(reader) = self.reader.take() {
            if reader.join().is_err() {
                log::error!("PulseAudio reader thread panicked");
            }
        }
    }
}

impl Drop for PulseMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn is_supported() -> SupportInfo {
    match open() {
        Ok(pa) => {
            drop(pa);
            SupportInfo::yes()
        }
        Err(e) => {
            log::info!("System audio unavailable: {}", e);
            SupportInfo::no("PulseAudio/PipeWire-Pulse not running")
        }
    }
}
