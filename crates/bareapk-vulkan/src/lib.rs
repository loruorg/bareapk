//! Vulkan for the machine code of Android apps, by the Vulkan of the computer.
//!
//! - `host` opens the library of the computer.
//! - `call` passes the arguments of an app to it.
//! - `functions` knows which functions need more than that, and finds the code behind a name.
//! - `objects` knows what a device still has when its app ends, and `gate` keeps an app that ends out of the driver.
//! - `instance` and `device` hide what Android does not have, and add what it has.
//! - `surface` and `swapchain` show pictures in a [`Window`], and `named` knows functions of the computer that get one of them.
//! - `names` lets the card of the computer say that it is the one of a phone.
//! - `packed` has the compressed pictures of phones, which most cards of computers cannot read.
//!
//! Handles and structures are those of the computer, because a 64-bit app has the same ones. Surfaces and swapchains have numbers
//! of their own.

mod call;
mod device;
mod functions;
mod gate;
mod host;
mod instance;
mod lists;
mod named;
mod names;
mod objects;
mod packed;
mod surface;
mod swapchain;

use std::sync::Arc;

pub use call::Arguments;
pub use functions::{Function, Vulkan};
pub use instance::version_of_cards;
pub use names::Names;
pub use packed::{Blocks, Unpack};

/// A surface of the app.
pub trait Window: Send + Sync {
    /// Width and height in pixels.
    fn size(&self) -> (u32, u32);

    /// Shows a picture. Each pixel has four bytes: red, green, blue and alpha. `stride` counts the bytes from one row to the next.
    fn show(&self, width: u32, height: u32, stride: usize, pixels: &[u8]);

    /// Waits until the screen can take one more picture.
    fn pace(&self);
}

/// Finds the window behind an address of `ANativeWindow`.
pub type Windows = Box<dyn Fn(u64) -> Option<Arc<dyn Window>> + Send + Sync>;

/// What this crate needs of the program around it.
pub struct Connections {
    pub windows: Windows,
    pub unpack: Unpack,
    /// Gets the name of something that an app needs and that is missing.
    pub missing: Box<dyn Fn(&str) + Send + Sync>,
    /// The app has asked for the graphics cards, and there is none.
    pub no_card: Box<dyn Fn() + Send + Sync>,
    /// The card of a phone that the app sees in place of the one of the computer.
    pub names: Option<Names>,
}
