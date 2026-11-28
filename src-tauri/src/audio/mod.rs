mod capture;
pub mod system;
mod wav;

pub use capture::{start_audio_capture, AudioHandle, AudioTrack};
