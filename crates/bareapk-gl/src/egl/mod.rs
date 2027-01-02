//! EGL 1.5: connects OpenGL ES with windows.
//!
//! The device starts with the first context. Before that, an app can ask for configurations without any cost.

pub(crate) mod config;
#[allow(non_upper_case_globals)] // The names are those of EGL.
pub mod constants;
#[cfg(feature = "draw")]
mod current;
#[cfg(feature = "draw")]
mod display;
#[cfg(feature = "draw")]
mod objects;
#[cfg(feature = "draw")]
mod surface;
#[cfg(feature = "draw")]
mod times;
pub(crate) mod wishes;

pub use self::config::Config;
#[cfg(feature = "draw")]
pub use self::display::{Egl, Opener};
#[cfg(feature = "draw")]
pub use self::surface::{Frame, Surface, Window};
#[cfg(feature = "draw")]
pub use self::times::Clock;

/// An error of EGL, such as `EGL_BAD_CONFIG`.
pub type Failure = i32;
pub type Done<T> = Result<T, Failure>;

/// Why a function of OpenGL did nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stopped {
    /// The thread has no context.
    NoContext,
    /// An address is wrong.
    Fault { argument: usize, needed: usize },
}

/// The only display.
pub const DISPLAY: u64 = 1;

/// The time that an app gives its pictures. The smallest number stands for none.
pub(crate) fn given(time: i64) -> Option<i64> {
    (time != i64::MIN).then_some(time)
}

#[cfg(all(test, feature = "draw"))]
mod tests;
