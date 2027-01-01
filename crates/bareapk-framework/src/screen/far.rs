//! Pictures of OpenGL that the host shows by itself, below the picture of the screen. That one has a hole at their place.

use std::convert::Infallible;

use bareapk_control::OwnPicture;
pub(crate) use bareapk_gl::remote::Frame;
use bareapk_vm::Vm;

use super::{Content, Part, Picture, Screen};
use crate::natives::view::surface::Target;
use crate::session::Session;

pub(crate) fn on_card() -> Vec<(String, u64)> {
    Vec::new()
}

pub(crate) fn rest(_: &Vm) {}

/// The card belongs to the page.
pub(crate) fn has_card(_: &Vm) -> bool {
    false
}

pub(crate) fn leave_card(_: &Vm) {}

/// Nobody here has the pixels.
pub(super) fn copy(frame: &Frame) -> Picture {
    let pixels = vec![0; frame.width as usize * frame.height as usize * 4];
    Picture { width: frame.width, height: frame.height, pixels }
}

/// The screen lets the picture of the host through.
pub(super) fn is_hole(_: &Frame) -> bool {
    true
}

/// Tells the host where its own pictures are.
pub(super) fn tell(session: &Session, parts: &[Part], (width, height): (u32, u32)) {
    let own = parts.iter().filter_map(|p| match &p.content {
        Content::Card(card) => Some((p, card.frame.context)),
        Content::Memory(_) => None,
    });
    let part = |at: i32, of: u32| at as f32 / of.max(1) as f32;
    let own: Vec<_> = own
        .map(|(p, context)| OwnPicture {
            context,
            left: part(p.x, width),
            top: part(p.y, height),
            width: part(p.size.0 as i32, width),
            height: part(p.size.1 as i32, height),
        })
        .collect();
    session.host.place_own(&own);
}

/// No graphics card puts pictures together.
pub(super) struct Scene(Infallible);

impl Scene {
    pub fn card(&self) -> Option<Scene> {
        match self.0 {}
    }
}

pub(super) fn scene(_: &[Part], _: (u32, u32)) -> Option<Scene> {
    None
}

#[derive(Default)]
pub(super) struct Cards;

impl Cards {
    pub fn rest(&self) {}

    pub fn look(&self, card: &Scene, _: &Scene, _: &mut dyn FnMut(&[u8], usize)) {
        match card.0 {}
    }
}

impl Screen {
    /// Counts a picture that the host has got on another way.
    pub fn count_far(&self) {
        self.frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *self.last_change.lock() = Some(std::time::Instant::now());
    }
}

impl Target {
    /// Counts the next picture of a context that this surface shows already. False when the surface shows something else.
    pub fn count_same(&self, frame: &Frame) -> bool {
        let shows = matches!(self.layer.content(), Some(Content::Card(card)) if card.frame == *frame);
        if shows {
            self.count();
            self.screen.count_far();
        }
        shows
    }
}
