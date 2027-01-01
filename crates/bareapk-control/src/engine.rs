use std::any::Any;
use std::time::Duration;

use crate::{Event, Failure, FailureKind, FrameView, Payload, Reply, Request};

/// The runtime behind a session. `bareapk-framework` implements it.
pub trait Engine: Send + Sync {
    /// Does what a request asks. It can be called from several threads at the same time, and can wait.
    fn handle(&self, request: Request) -> Result<(Reply, Payload), Failure>;

    /// The last call, after the end of the session and right before that of the process. It saves what is not saved yet. Nothing
    /// else has to be put away, because the system takes it back faster.
    fn leave(&self) {}
}

/// The refresh of a screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Beat {
    /// Time until the next refresh.
    pub until: Duration,
    /// Time between two of them.
    pub interval: Duration,
}

/// Refreshes of a screen for each picture of an app. Phones have up to 185 refreshes in a second. An app on a faster screen
/// draws for each second or third one, so that all its pictures stay for the same time.
pub fn every(rate: f32) -> u32 {
    const FASTEST: f32 = 186.0;
    (rate / FASTEST).ceil().max(1.0) as u32
}

/// The same for an app on a phone whose screen has another rate than that of the computer. All its pictures still stay for the
/// same time, at a rate that is as near to that of the phone as this allows.
pub fn every_near(rate: f32, wanted: f32) -> u32 {
    let fewest = every(rate);
    let most = (rate / wanted.max(1.0)).ceil().max(1.0) as u32;
    let far = |n: &u32| (rate / *n as f32 / wanted).ln().abs();
    (fewest..=most.max(fewest)).min_by(|a, b| far(a).total_cmp(&far(b))).unwrap_or(fewest)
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

/// A picture that the host has drawn by itself, because the calls of the app for OpenGL went there. All numbers are parts of the
/// screen, from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OwnPicture {
    /// The context that draws it.
    pub context: u32,
    /// The left edge.
    pub left: f32,
    /// The upper edge.
    pub top: f32,
    /// The part of the width.
    pub width: f32,
    /// The part of the height.
    pub height: f32,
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

    /// Where the pictures of the host itself are, below the next picture that [`present`](Self::present) gets. That one lets
    /// them through.
    fn place_own(&self, pictures: &[OwnPicture]) {
        let _ = pictures;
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

    /// The app wants to give the graphics card up, because nobody sees what it draws. After this, the window shows pictures from
    /// memory. False when it cannot, and then the app keeps the card.
    fn leave_card(&self) -> bool {
        true
    }
}
