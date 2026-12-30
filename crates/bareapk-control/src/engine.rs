use std::any::Any;

use crate::{Event, Failure, FrameView, Payload, Reply, Request};

/// The runtime behind a session. `bareapk-framework` implements it.
pub trait Engine: Send + Sync {
    /// Does what a request asks. It can be called from several threads at the same time, and can wait.
    fn handle(&self, request: Request) -> Result<(Reply, Payload), Failure>;
}

/// What an engine needs from its surroundings.
pub trait EngineHost: Send + Sync {
    /// Something happened. The call returns quickly.
    fn event(&self, event: Event);

    /// A new picture is ready. The view is valid only during the call.
    fn present(&self, frame: FrameView<'_>);

    /// The same for a picture with parts that are on a graphics card. `scene` is a `Scene` of the crate that draws them. False
    /// when the host cannot show it. Then the pixels go to [`present`](Self::present).
    fn present_scene(&self, scene: &(dyn Any + Send + Sync)) -> bool {
        let _ = scene;
        false
    }

    /// False when [`present`](Self::present) does nothing, so that no picture has to be put together for it.
    fn takes_pictures(&self) -> bool {
        true
    }
}
