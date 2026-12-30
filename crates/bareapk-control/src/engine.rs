use std::time::Duration;

use crate::{Event, Failure, FrameView, Payload, Reply, Request};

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

/// What an engine needs from its surroundings.
pub trait EngineHost: Send + Sync {
    /// Something happened. The call returns quickly.
    fn event(&self, event: Event);

    /// A new picture is ready. The view is valid only during the call.
    fn present(&self, frame: FrameView<'_>);

    /// The next refresh of the screen that shows the pictures. None when there is no such screen or it does not say this,
    /// and then the engine has a clock of its own.
    fn beat(&self) -> Option<Beat> {
        None
    }
}
