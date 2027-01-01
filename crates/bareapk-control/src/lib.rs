//! Messages between a BareAPK session and the program that controls it.
//!
//! A controller sends [`Request`]s and gets one [`Reply`] or [`Failure`] for each. The session sends [`Event`]s at any
//! time. [`Channel`] carries both over a pair of byte streams. Screens go through a [`FrameBuffer`], a memory-mapped file.

#![warn(missing_docs)]

mod channel;
mod engine;
mod event;
mod failure;
mod frame;
mod options;
pub mod phone;
mod request;

pub use channel::{Channel, FromController, FromSession, Payload, Receiver, Sender};
pub use engine::{Beat, Engine, EngineHost, OwnPicture, WindowSize, every, every_near};
pub use event::{Event, ExitReason, LogLevel, LogLine, Need, PointerShape, WindowState};
pub use failure::{Failure, FailureKind};
pub use frame::{Frame, FrameBuffer, FrameView};
pub use options::{Display, Network, OpenPorts, Orientation, SessionOptions, Theme};
pub use phone::Phone;
pub use request::{
    Bounds, Intent, IntentKind, IntentValue, KeyAction, MemoryPart, MemoryReport, MemorySite, NextStart,
    NotificationInfo, OpenPort, PointerAction, Reply, Request, SessionInfo, ShortcutInfo, StartPart, Stats,
    ViewNode,
};
