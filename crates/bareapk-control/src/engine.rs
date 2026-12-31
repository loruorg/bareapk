use std::any::Any;
use std::time::Duration;

use crate::{Event, Failure, FailureKind, FrameView, Payload, Reply, Request};

/// The runtime behind a session. `bareapk-framework` implements it.
pub trait Engine: Send + Sync {
    /// Does what a request asks. It can be called from several threads at the same time, and can wait.
    fn handle(&self, request: Request) -> Result<(Reply, Payload), Failure>;
}

/// The refresh of a screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Beat {
    /// Time until the next refresh.
    pub until: Duration,
    /// Time between two of them.
    pub interval: Duration,
}

/// The inside of a window of the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowSize {
    /// Pixels of the host.
    pub width: u32,
    /// Pixels of the host.
    pub height: u32,
    /// Dots per inch that belong to the scale of the host.
    pub density: u32,
}

/// What an engine needs from its surroundings.
pub trait EngineHost: Send + Sync {
    /// Something happened. The call returns quickly.
    fn event(&self, event: Event);

    /// A new picture is ready. The view is valid only during the call.
    fn present(&self, frame: FrameView<'_>);

    /// The size of the window that the screen has to follow, once it is known. The engine asks before the app starts, because
    /// a change after that can start its activity again.
    fn window(&self) -> Option<WindowSize> {
        None
    }

    /// Restores the window and brings it to the front, on Wayland with an activation token. This can wait for the system.
    fn show_window(&self, activation_token: Option<String>) -> Result<(), Failure> {
        let _ = activation_token;
        let text = "this app runs without a window. Start it with the option `window` to get one";
        Err(Failure::new(FailureKind::Unsupported, text))
    }

    /// The next refresh of the screen that shows the pictures. None when there is no such screen or it does not say this,
    /// and then the engine has a clock of its own.
    fn beat(&self) -> Option<Beat> {
        None
    }

    /// Shows a new picture with parts that are on a graphics card. `scene` is a `Scene` of the crate that draws them. False when
    /// the host cannot show it. Then the pixels go to [`present`](Self::present).
    fn present_scene(&self, scene: &(dyn Any + Send + Sync)) -> bool {
        let _ = scene;
        false
    }

    /// Counts a new picture whose pixels nobody wants, so that the engine need not put them together. False when somebody
    /// looks, and then the engine has to call [`present`](Self::present).
    fn pass(&self) -> bool {
        false
    }

    /// The screen stands still for some time, so memory for pictures can go. False when somebody still looks at the last
    /// one, and then the engine calls again later.
    fn rest(&self) -> bool {
        true
    }
}
