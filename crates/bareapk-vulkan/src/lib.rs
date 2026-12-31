//! Vulkan for the machine code of Android apps, by the Vulkan of the computer.
//!
//! - `host` opens the library of the computer.
//! - `call` passes the arguments of an app to it.
//! - `functions` knows which functions need more than that, and finds the code behind a name.
//! - `instance` and `device` hide what Android does not have, and add what it has.
//! - `surface` and `swapchain` show pictures in a [`Window`].
//!
//! Handles and structures are those of the computer, because a 64-bit app has the same ones. Surfaces and swapchains have numbers
//! of their own.

mod call;
mod device;
mod functions;
mod host;
mod instance;
mod lists;
mod surface;
mod swapchain;

use std::sync::Arc;

pub use call::Arguments;
pub use functions::{Function, Vulkan};
pub use instance::version_of_cards;

/// A surface of the app.
pub trait Window: Send + Sync {
    /// Width and height in pixels.
    fn size(&self) -> (u32, u32);

    /// Shows a picture. Each pixel has four bytes: red, green, blue and alpha.
    fn show(&self, width: u32, height: u32, pixels: &[u8]);

    /// Waits until the screen can take one more picture.
    fn pace(&self);
}

/// Finds the window behind an address of `ANativeWindow`.
pub type Windows = Box<dyn Fn(u64) -> Option<Arc<dyn Window>> + Send + Sync>;
