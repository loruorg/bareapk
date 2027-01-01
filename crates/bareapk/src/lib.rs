//! Runs Android apps as normal programs on macOS, Windows and Linux.
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use bareapk::Runtime;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let runtime = Runtime::open()?;
//! let app = runtime.app("notes.apk").profile("work").start()?;
//! app.wait_for("text=New note", Duration::from_secs(10))?.tap()?;
//! app.type_text("Buy guavas")?;
//! std::fs::write("notes.png", app.screenshot()?)?;
//! app.stop()?;
//! # Ok(())
//! # }
//! ```
//!
//! Each app is a child process with its own data folder (its profile), so many apps run at the same time and one crash
//! ends one app.

#![warn(missing_docs)]

pub mod actions;
mod app;
mod browser;
mod drawable;
pub mod engine;
mod host;
mod key;
pub mod links;
mod lock;
pub mod methods;
mod package;
mod picture;
pub mod platform;
pub mod prepare;
mod runtime;
mod selector;
pub mod server;
pub mod session;
pub mod setup;
mod vulkan;
mod window;

pub use app::{App, Element, Events};
pub use bareapk_control::phone;
pub use bareapk_control::{
    Bounds, Display, Event, ExitReason, Failure, FailureKind, Frame, Intent, IntentKind, IntentValue,
    KeyAction, LogLevel, LogLine, MemoryPart, MemoryReport, MemorySite, Network, NextStart, NotificationInfo,
    OpenPort, OpenPorts, Orientation, Phone, PointerAction, Reply, Request, SessionInfo, SessionOptions,
    ShortcutInfo, StartPart, Stats, Theme, ViewNode,
};
pub use key::Key;
pub use package::AppPackage;
pub use runtime::{AppBuilder, Runtime};
pub use selector::Selector;

/// Result of everything that talks to an app.
pub type Result<T, E = Failure> = std::result::Result<T, E>;
