use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::audio::AudioTrack;
use crate::capture::{PixelFormat, RawFrame};
use crate::utils::ffmpeg::{ffmpeg_command, ffmpeg_path};

/// Summary of a finished streaming encode.
#[derive(Debug, Clone)]
pub struct EncodedVideo {
    pub path: PathBuf,
    pub frames: u64,
    pub duration: Duration,
}

/// A streaming encoder that pipes raw frames to FFmpeg in real-time.
pub struct StreamingEncoder {
    child: Child,
    output_path: PathBuf,
    fps: u32,
    format: PixelFormat,
    width: u32,
    height: u32,
    frames_written: u64,
    /// Background thread that continuously drains FFmpeg's stderr.
    stderr_thread: Option<JoinHandle<Vec<u8>>>,
}

/// Pads odd dimensions up to even ones; libx264 yuv420p rejects odd sizes.
const EVEN_PAD_FILTER: &str = "pad=ceil(iw/2)*2:ceil(ih/2)*2";

impl StreamingEncoder {
    /// Build the FFmpeg argument list for a rawvideo â†’ H.264 MP4 encode.
    fn ffmpeg_args(
        output_path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        format: PixelFormat,
    ) -> Vec<String> {
        [
            "-hide_banner",
            "-y",
            "-f",
            "rawvideo",
            "-pixel_format",
            format.ffmpeg_name(),
            "-video_size",
            &format!("{}x{}", width, height),
            "-framerate",
            &fps.to_string(),
            "-i",
            "pipe:0",
            "-vf",
            EVEN_PAD_FILTER,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "23",
            "-pix_fmt",
            "yuv420p",
            output_path.to_str().unwrap_or("output.mp4"),
        ]
        .iter()
        .map(|s| s.to_string())
        .collect()
    }

    /// Start an FFmpeg process ready to receive raw `format` frames on stdin.
    pub fn start(
        output_path: &Path,
        width: u32,
        height: u32,
        fps: u32,
        format: PixelFormat,
    ) -> Result<Self, String> {
        let fps = fps.max(1);

        // Ensure output directory exists
        if let Some(parent) = output_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create output dir: {}", e))?;
        }

        let mut child = ffmpeg_command()
            .args(Self::ffmpeg_args(output_path, width, height, fps, format))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to spawn ffmpeg ({}): {}. Is ffmpeg installed?", ffmpeg_path().display(), e))?;

        // Drain stderr on a dedicated thread. FFmpeg writes progress/stats to
        // stderr continuously; if this pipe is left unread its OS buffer fills
        // (~64KB), FFmpeg blocks writing to it and stops reading stdin, which
        // in turn blocks our frame writes and deadlocks the capture loop â€” so
        // "stop" would never be observed. Reading it out keeps FFmpeg flowing
        // and preserves the log for error reporting on failure.
        let stderr_thread = child.stderr.take().map(|mut err| {
            std::thread::Builder::new()
                .name("tapeit-ffmpeg-stderr".into())
                .spawn(move || {
                    let mut buf = Vec::new();
                    let _ = err.read_to_end(&mut buf);
                    buf
                })
                .expect("failed to spawn ffmpeg stderr drain thread")
        });

        Ok(Self {
            child,
            output_path: output_path.to_path_buf(),
            fps,
            format,
            width,
            height,
            frames_written: 0,
            stderr_thread,
        })
    }

    /// Write a single frame to the FFmpeg process.
    pub fn write_frame(&mut self, frame: &RawFrame) -> Result<(), String> {
        if frame.format != self.format || frame.width != self.width || frame.height != self.height
        {
            return Err(format!(
                "Frame shape changed: got {}x{} {:?}, encoder expects {}x{} {:?}",
                frame.width, frame.height, frame.format, self.width, self.height, self.format
            ));
        }
        let stdin = self.child.stdin.as_mut().ok_or("FFmpeg stdin is closed")?;
        stdin
            .write_all(&frame.data)
            .map_err(|e| format!("FFmpeg write error: {}", e))?;
        self.frames_written += 1;
        Ok(())
    }

    /// Close stdin and wait for FFmpeg to finish.
    /// Returns the output path and the duration of video written.
    pub fn finish(mut self) -> Result<EncodedVideo, String> {
        // Close stdin to signal end of input
        drop(self.child.stdin.take());

        let status = self
            .child
            .wait()
            .map_err(|e| format!("FFmpeg error: {}", e))?;

        // Collect the stderr that the drain thread has been reading. It returns
        // once FFmpeg exits and closes the pipe (which just happened).
        let stderr = self
            .stderr_thread
            .take()
            .and_then(|h| h.join().ok())
            .map(|buf| String::from_utf8_lossy(&buf).into_owned())
            .unwrap_or_default();

        if status.success() {
            Ok(EncodedVideo {
                path: self.output_path,
                frames: self.frames_written,
                duration: Duration::from_secs_f64(self.frames_written as f64 / self.fps as f64),
            })
        } else {
            Err(format!("FFmpeg failed: {}", stderr))
        }
    }
}

/// Sample rate every audio track is resampled to in the output.
const OUTPUT_SAMPLE_RATE: u32 = 48_000;

/// Offsets smaller than this (seconds) are treated as zero.
const OFFSET_EPSILON: f64 = 0.0005;

/// Signed `a - b` in seconds.
fn signed_secs(a: Instant, b: Instant) -> f64 {
    if a >= b {
        (a - b).as_secs_f64()
    } else {
        -(b - a).as_secs_f64()
    }
}

/// Build the `-filter_complex` graph for audio inputs `1..=offsets.len()`.
///
/// `offsets[i]` is track `i`'s first sample time minus the video start, in
/// seconds. Positive → the track started late and is delayed; negative → it
/// started early and the head is trimmed. Every track is resampled to 48 kHz
/// stereo; several tracks are summed with `amix`. The result is `[aout]`.
pub fn build_filter(offsets: &[f64]) -> String {
    let single = offsets.len() == 1;
    let mut parts: Vec<String> = offsets
        .iter()
        .enumerate()
        .map(|(i, &d)| {
            let align = if d > OFFSET_EPSILON {
                format!("adelay=delays={}:all=1,", (d * 1000.0).round() as u64)
            } else if d < -OFFSET_EPSILON {
                format!("atrim=start={:.6},asetpts=PTS-STARTPTS,", -d)
            } else {
                String::new()
            };
            let label = if single { "aout".to_string() } else { format!("a{}", i) };
            format!(
                "[{}:a]{}aresample={},aformat=channel_layouts=stereo[{}]",
                i + 1,
                align,
                OUTPUT_SAMPLE_RATE,
                label
            )
        })
        .collect();

    if !single {
        let inputs: String = (0..offsets.len()).map(|i| format!("[a{}]", i)).collect();
        parts.push(format!(
            "{}amix=inputs={}:duration=longest:normalize=0[aout]",
            inputs,
            offsets.len()
        ));
    }
    parts.join(";")
}

/// FFmpeg arguments for [`mux`].
fn mux_args(video: &Path, tracks: &[AudioTrack], offsets: &[f64], video_duration: Duration, output: &Path) -> Vec<String> {
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-y".into(), "-i".into(), video.to_string_lossy().into_owned()];
    for t in tracks {
        args.push("-i".into());
        args.push(t.path.to_string_lossy().into_owned());
    }
    args.extend([
        "-filter_complex".into(),
        build_filter(offsets),
        "-map".into(),
        "0:v".into(),
        "-map".into(),
        "[aout]".into(),
        "-c:v".into(),
        "copy".into(),
        "-c:a".into(),
        "aac".into(),
        "-b:a".into(),
        "128k".into(),
        // Audio and video are both cut to exactly the video's length.
        "-t".into(),
        format!("{:.3}", video_duration.as_secs_f64()),
        output.to_string_lossy().into_owned(),
    ]);
    args
}

/// Mux `video` with the given audio tracks into `output`.
///
/// Each track is aligned to `video_start` (t = 0 of the video) using its
/// `first_sample_at`, resampled to 48 kHz stereo and mixed. Tracks with no
/// samples must be filtered out by the caller.
pub fn mux(
    video: &Path,
    tracks: &[AudioTrack],
    video_start: Instant,
    video_duration: Duration,
    output: &Path,
) -> Result<(), String> {
    if tracks.is_empty() {
        return Err("No audio tracks to mux".into());
    }
    let offsets: Vec<f64> = tracks
        .iter()
        .map(|t| t.first_sample_at.map_or(0.0, |at| signed_secs(at, video_start)))
        .collect();
    for (t, d) in tracks.iter().zip(&offsets) {
        log::info!(
            "Mux track {:?}: {} Hz, {} ch, offset {:+.3}s, {} dropped chunks",
            t.path,
            t.sample_rate,
            t.channels,
            d,
            t.dropped_chunks
        );
    }

    let out = ffmpeg_command()
        .args(mux_args(video, tracks, &offsets, video_duration, output))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to run ffmpeg mux: {}", e))?;

    if out.status.success() {
        Ok(())
    } else {
        Err(format!("FFmpeg mux failed: {}", String::from_utf8_lossy(&out.stderr)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_args_use_pixel_format_and_pad_filter() {
        let args = StreamingEncoder::ffmpeg_args(
            Path::new("out.mp4"),
            1919,
            1081,
            30,
            PixelFormat::Xbgr,
        );
        let pos = |flag: &str| args.iter().position(|a| a == flag).unwrap();
        assert_eq!(args[pos("-pixel_format") + 1], "0bgr");
        assert_eq!(args[pos("-video_size") + 1], "1919x1081");
        assert_eq!(args[pos("-framerate") + 1], "30");
        assert_eq!(args[pos("-vf") + 1], EVEN_PAD_FILTER);
        // The filter must come after the input, before the output.
        assert!(pos("-i") < pos("-vf"));
        assert_eq!(args.last().unwrap(), "out.mp4");
    }

    #[test]
    fn filter_single_track_zero_offset() {
        assert_eq!(
            build_filter(&[0.0]),
            "[1:a]aresample=48000,aformat=channel_layouts=stereo[aout]"
        );
        // Sub-millisecond offsets count as zero.
        assert_eq!(build_filter(&[0.0002]), build_filter(&[0.0]));
    }

    #[test]
    fn filter_single_track_positive_offset_delays() {
        assert_eq!(
            build_filter(&[0.25]),
            "[1:a]adelay=delays=250:all=1,aresample=48000,aformat=channel_layouts=stereo[aout]"
        );
    }

    #[test]
    fn filter_single_track_negative_offset_trims() {
        assert_eq!(
            build_filter(&[-0.1234]),
            "[1:a]atrim=start=0.123400,asetpts=PTS-STARTPTS,aresample=48000,aformat=channel_layouts=stereo[aout]"
        );
    }

    #[test]
    fn filter_two_tracks_mixes() {
        assert_eq!(
            build_filter(&[-0.05, 0.02]),
            "[1:a]atrim=start=0.050000,asetpts=PTS-STARTPTS,aresample=48000,aformat=channel_layouts=stereo[a0];\
             [2:a]adelay=delays=20:all=1,aresample=48000,aformat=channel_layouts=stereo[a1];\
             [a0][a1]amix=inputs=2:duration=longest:normalize=0[aout]"
        );
    }

    #[test]
    fn mux_args_cut_to_video_length_without_shortest() {
        let track = |p: &str| AudioTrack {
            path: PathBuf::from(p),
            sample_rate: 44_100,
            channels: 1,
            first_sample_at: None,
            dropped_chunks: 0,
        };
        let tracks = [track("a.sys.tmp.wav"), track("a.mic.tmp.wav")];
        let args = mux_args(
            Path::new("a.tmp.mp4"),
            &tracks,
            &[0.0, 0.0],
            Duration::from_millis(12_345),
            Path::new("a.mp4"),
        );
        let pos = |flag: &str| args.iter().position(|a| a == flag).unwrap();
        assert!(!args.iter().any(|a| a == "-shortest"));
        assert_eq!(args[pos("-t") + 1], "12.345");
        assert_eq!(args.iter().filter(|a| *a == "-i").count(), 3);
        assert_eq!(args[pos("-c:v") + 1], "copy");
        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "[aout]"));
        assert_eq!(args.last().unwrap(), "a.mp4");
    }
}
