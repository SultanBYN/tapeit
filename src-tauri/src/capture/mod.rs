mod recorder;
mod sources;

pub use recorder::{RecordingState, ScreenRecorder};
pub use sources::{CaptureSource, get_available_sources};
