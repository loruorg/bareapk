//! Pictures of a screen that are on the graphics card, and the card as the one that puts all of them together.

use std::sync::Arc;

pub(crate) use bareapk_gl::egl::Frame;
pub(super) use bareapk_gl::show::Scene;
use bareapk_gl::show::{Composer, Gpu, Piece, Pixels, Source};
use bareapk_vm::Vm;
use parking_lot::Mutex;

use super::{Content, Part, Picture};
use crate::gl::Gl;
use crate::session::Session;
use crate::sheet::Sheet;

/// Gives memory of the card back while nobody draws.
pub(crate) fn rest(vm: &Vm) {
    if let Some(gl) = vm.known_extension::<Gl>() {
        gl.egl.rest();
    }
}

/// Whether the app draws on a graphics card that it can give up.
pub(crate) fn has_card(vm: &Vm) -> bool {
    vm.known_extension::<Gl>().is_some_and(|gl| gl.egl.has_card())
}

/// Bytes in pictures and in buffers that the card has for this program.
pub(crate) fn on_card() -> (u64, u64) {
    bareapk_gl::gpu::used()
}

/// Lets the processor draw in place of the card, until the app draws much again.
pub(crate) fn leave_card(vm: &Vm) {
    if let Some(gl) = vm.known_extension::<Gl>() {
        gl.leave_card();
    }
}

/// Copies a picture into memory.
pub(super) fn copy(frame: &Frame) -> Picture {
    Picture { width: frame.width, height: frame.height, pixels: frame.pixels() }
}

/// All pictures have their pixels here.
pub(super) fn is_hole(_: &Frame) -> bool {
    false
}

/// The host has no picture of its own.
pub(super) fn tell(_: &Session, _: &[Part], _: (u32, u32)) {}

/// The parts for a graphics card that puts them together. None when no part is on one.
pub(super) fn scene(parts: &[Part], (width, height): (u32, u32)) -> Option<Scene> {
    parts.iter().any(|p| matches!(p.content, Content::Card(_))).then_some(())?;
    let piece = |p: &Part| Piece {
        source: match &p.content {
            Content::Memory(picture) => Source::Memory(picture.clone()),
            Content::Card(card) => Source::Card(card.frame.clone()),
        },
        x: p.x,
        y: p.y,
        size: p.size,
        alpha: p.alpha,
        dim: p.dim,
    };
    Some(Scene { width, height, pieces: parts.iter().map(piece).collect() })
}

/// Puts scenes together. The card of the last one stays ready for the next.
#[derive(Default)]
pub(super) struct Cards(Mutex<Option<Composer>>);

impl Cards {
    /// Forgets the card.
    pub fn rest(&self) {
        *self.0.lock() = None;
    }

    /// Shows `f` the pixels of a scene and the bytes of a row.
    pub fn look(&self, card: &Arc<Gpu>, scene: &Scene, f: &mut dyn FnMut(&[u8], usize)) {
        let mut composer = self.0.lock();
        let composer = match &mut *composer {
            Some(known) if known.is_on(card) => known,
            other => other.insert(Composer::new(card)),
        };
        composer.look(scene, f);
    }
}

impl Pixels for Sheet {
    fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn version(&self) -> u64 {
        self.version()
    }

    fn see(&self, f: &mut dyn FnMut(&[u8])) {
        f(&self.look());
    }
}
