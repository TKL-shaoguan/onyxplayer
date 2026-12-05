//! Audio subsystem: device output, DSP and time stretching.

pub mod dsp;
pub mod output;
pub mod stretch;

pub use output::{AudioClock, AudioControl, AudioHandle, AudioSink};
