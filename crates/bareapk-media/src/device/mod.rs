//! The loudspeaker and the microphone of the computer.

#[cfg(any(target_os = "macos", windows))]
mod host;
#[cfg(target_os = "linux")]
mod pulse;
#[cfg(any(target_os = "macos", windows, test))]
mod queue;
#[cfg(target_os = "wasi")]
mod web;

#[cfg(target_os = "wasi")]
pub use web::{Open, provide};

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use crate::mixer::Frame;

/// Gives the next frames of two channels. The device calls it from a thread of its own.
pub type Fill = Box<dyn FnMut(&mut [Frame]) + Send>;
/// Takes the next frames that the microphone has heard. The device calls it from a thread of its own.
pub type Hear = Box<dyn FnMut(&[Frame]) + Send>;

/// An open loudspeaker or microphone. It is closed when this is dropped.
pub trait Device: Send {
    /// True when the user has taken it away, or it failed.
    fn is_lost(&self) -> bool;
}

/// Why there is no loudspeaker or no microphone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoDevice(pub String);

impl fmt::Display for NoDevice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "there is no sound device: {}", self.0)
    }
}

impl std::error::Error for NoDevice {}

/// How a loudspeaker works on a busy computer.
pub struct Care {
    /// Called at the start of the thread that asks for the sound.
    pub prepare: fn(),
    /// Counts how often the sound came too late.
    pub gaps: Arc<AtomicU32>,
}

impl Default for Care {
    fn default() -> Care {
        Care { prepare: || (), gaps: Arc::default() }
    }
}

/// Opens the loudspeaker that the user has chosen in the system, for `rate` frames in a second.
pub fn open(rate: u32, fill: Fill) -> Result<Box<dyn Device>, NoDevice> {
    open_with(rate, fill, Care::default())
}

/// The same with more to say. Sound waits for the loudspeaker, and more of it after a gap.
pub fn open_with(rate: u32, fill: Fill, care: Care) -> Result<Box<dyn Device>, NoDevice> {
    #[cfg(any(target_os = "macos", windows))]
    return host::open(rate, fill, care);
    #[cfg(target_os = "linux")]
    return pulse::open(rate, fill, care);
    #[cfg(target_os = "wasi")]
    return web::open(rate, fill, care);
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux", target_os = "wasi")))]
    {
        let _ = (rate, fill, care);
        Err(NoDevice("this system is not supported".into()))
    }
}

/// Opens the microphone that the user has chosen in the system, for `rate` frames in a second. A microphone with one channel is
/// heard on both.
pub fn listen(rate: u32, hear: Hear) -> Result<Box<dyn Device>, NoDevice> {
    #[cfg(any(target_os = "macos", windows))]
    return host::listen(rate, hear);
    #[cfg(target_os = "linux")]
    return pulse::listen(rate, hear);
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = (rate, hear);
        Err(NoDevice("this system is not supported".into()))
    }
}
