//! The loudspeaker and the microphone of the computer.

#[cfg(any(target_os = "macos", windows))]
mod host;
#[cfg(target_os = "linux")]
mod pulse;
#[cfg(target_os = "wasi")]
mod web;

#[cfg(target_os = "wasi")]
pub use web::{Open, provide};

use std::fmt;

use crate::mixer::Frame;

/// Gives the next frames of two channels. The device calls it from a thread of its own.
pub type Fill = Box<dyn FnMut(&mut [Frame]) + Send>;
/// Takes the next frames that the microphone has heard. The device calls it from a thread of its own.
pub type Hear = Box<dyn FnMut(&[Frame]) + Send>;

/// An open loudspeaker or microphone. It is closed when this is dropped.
pub trait Device {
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

/// Opens the loudspeaker that the user has chosen in the system, for `rate` frames in a second.
pub fn open(rate: u32, fill: Fill) -> Result<Box<dyn Device>, NoDevice> {
    #[cfg(any(target_os = "macos", windows))]
    return host::open(rate, fill);
    #[cfg(target_os = "linux")]
    return pulse::open(rate, fill);
    #[cfg(target_os = "wasi")]
    return web::open(rate, fill);
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux", target_os = "wasi")))]
    {
        let _ = (rate, fill);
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
