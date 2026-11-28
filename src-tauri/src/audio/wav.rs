//! Streaming 32-bit float WAV writer.
//!
//! The header is written up front with zero sizes and patched in
//! [`WavStreamWriter::finalize`], so samples go straight to disk and nothing
//! accumulates in memory for the length of a recording.

use std::fs::File;
use std::io::{self, BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

/// Size of the canonical RIFF/WAVE header written by [`WavStreamWriter`].
pub const WAV_HEADER_LEN: u64 = 44;

/// WAVE_FORMAT_IEEE_FLOAT.
const FORMAT_IEEE_FLOAT: u16 = 3;
const BYTES_PER_SAMPLE: u16 = 4;

/// Largest data chunk the 32-bit RIFF size fields can describe.
const MAX_DATA_BYTES: u64 = u32::MAX as u64 - (WAV_HEADER_LEN - 8);

pub struct WavStreamWriter {
    file: BufWriter<File>,
    data_bytes: u64,
    sample_rate: u32,
    channels: u16,
    /// Set once the 4 GiB RIFF limit is reached; further samples are dropped.
    full: bool,
}

impl WavStreamWriter {
    /// Create `path` and write a 44-byte header with both sizes set to 0.
    pub fn create(path: &Path, sample_rate: u32, channels: u16) -> io::Result<Self> {
        let mut file = BufWriter::new(File::create(path)?);
        write_header(&mut file, sample_rate, channels, 0)?;
        Ok(Self {
            file,
            data_bytes: 0,
            sample_rate,
            channels,
            full: false,
        })
    }

    /// Append interleaved samples as little-endian IEEE float 32.
    pub fn write_f32(&mut self, samples: &[f32]) -> io::Result<()> {
        if self.full {
            return Ok(());
        }
        let bytes = samples.len() as u64 * BYTES_PER_SAMPLE as u64;
        if self.data_bytes + bytes > MAX_DATA_BYTES {
            self.full = true;
            log::error!(
                "WAV data reached the 4 GiB RIFF limit ({} Hz, {} ch); later audio is dropped",
                self.sample_rate,
                self.channels
            );
            return Ok(());
        }
        for &s in samples {
            self.file.write_all(&s.to_le_bytes())?;
        }
        self.data_bytes += bytes;
        Ok(())
    }

    /// Bytes of sample data written so far.
    pub fn data_bytes(&self) -> u64 {
        self.data_bytes
    }

    /// Flush, then seek back and patch the RIFF and data chunk sizes.
    pub fn finalize(mut self) -> io::Result<()> {
        self.file.flush()?;
        let data = self.data_bytes as u32; // bounded by MAX_DATA_BYTES
        let riff = data + (WAV_HEADER_LEN as u32 - 8);
        let file = self.file.get_mut();
        file.seek(SeekFrom::Start(4))?;
        file.write_all(&riff.to_le_bytes())?;
        file.seek(SeekFrom::Start(40))?;
        file.write_all(&data.to_le_bytes())?;
        file.flush()?;
        Ok(())
    }
}

fn write_header<W: Write>(w: &mut W, sample_rate: u32, channels: u16, data: u32) -> io::Result<()> {
    let block_align = channels * BYTES_PER_SAMPLE;
    let byte_rate = sample_rate * block_align as u32;
    w.write_all(b"RIFF")?;
    w.write_all(&(data + (WAV_HEADER_LEN as u32 - 8)).to_le_bytes())?;
    w.write_all(b"WAVE")?;
    w.write_all(b"fmt ")?;
    w.write_all(&16u32.to_le_bytes())?;
    w.write_all(&FORMAT_IEEE_FLOAT.to_le_bytes())?;
    w.write_all(&channels.to_le_bytes())?;
    w.write_all(&sample_rate.to_le_bytes())?;
    w.write_all(&byte_rate.to_le_bytes())?;
    w.write_all(&block_align.to_le_bytes())?;
    w.write_all(&(BYTES_PER_SAMPLE * 8).to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&data.to_le_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16_at(b: &[u8], i: usize) -> u16 {
        u16::from_le_bytes([b[i], b[i + 1]])
    }
    fn u32_at(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
    }

    #[test]
    fn finalize_patches_header_sizes() {
        let dir = std::env::temp_dir().join(format!("tapeit-wav-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.wav");

        let (rate, channels, frames) = (44_100u32, 2u16, 1000usize);
        let mut w = WavStreamWriter::create(&path, rate, channels).unwrap();
        let samples: Vec<f32> = (0..frames * channels as usize)
            .map(|i| (i as f32 / 100.0).sin())
            .collect();
        // Write in two chunks to exercise streaming.
        let (a, b) = samples.split_at(700);
        w.write_f32(a).unwrap();
        w.write_f32(b).unwrap();
        w.finalize().unwrap();

        let bytes = std::fs::read(&path).unwrap();
        let data_len = (frames * channels as usize * 4) as u32;
        assert_eq!(bytes.len() as u64, WAV_HEADER_LEN + data_len as u64);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u32_at(&bytes, 4), 36 + data_len);
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(u16_at(&bytes, 20), 3); // IEEE float
        assert_eq!(u16_at(&bytes, 22), channels);
        assert_eq!(u32_at(&bytes, 24), rate);
        assert_eq!(u32_at(&bytes, 28), rate * channels as u32 * 4);
        assert_eq!(u16_at(&bytes, 32), channels * 4);
        assert_eq!(u16_at(&bytes, 34), 32);
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(u32_at(&bytes, 40), data_len);
        // First sample round-trips exactly.
        assert_eq!(f32::from_le_bytes(bytes[44..48].try_into().unwrap()), samples[0]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
