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
