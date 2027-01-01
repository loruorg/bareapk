//! The graphics card that the app draws on puts the pictures into the window by itself.

use std::sync::Arc;

use bareapk_control::FrameView;
use bareapk_gl::show::{self, Gpu, Piece, Pixels, Presenter, Scene, Source};
use winit::window::Window;

use super::{super::view::Place, Surface};

pub(super) struct Card(Presenter);

/// A picture that came from memory.
struct Copy {
    size: (u32, u32),
    bytes: Vec<u8>,
}

impl Pixels for Copy {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn version(&self) -> u64 {
        0
    }

    fn see(&self, f: &mut dyn FnMut(&[u8])) {
        f(&self.bytes);
    }
}

impl Card {
    pub fn new(window: &Arc<Window>, gpu: &Arc<Gpu>) -> Result<Self, String> {
        Presenter::new(gpu, Arc::clone(window)).map(Self)
    }
}

fn place_of(p: Place) -> show::Place {
    show::Place { left: p.left, top: p.top, width: p.width, height: p.height }
}

impl Surface for Card {
    fn is_card(&self) -> bool {
        true
    }

    fn show(&mut self, frame: &FrameView<'_>, place: Place, window: (u32, u32)) -> Result<(), String> {
        let row = frame.width as usize * 4;
        let rows = frame.pixels.chunks(frame.stride.max(1)).take(frame.height as usize);
        let bytes: Vec<u8> = rows.flat_map(|r| &r[..row.min(r.len())]).copied().collect();
        let size = (frame.width, frame.height);
        let source = Source::Memory(Arc::new(Copy { size, bytes }));
        let piece = Piece { source, x: 0, y: 0, size, alpha: 1.0, dim: 0.0 };
        let scene = Scene { width: size.0, height: size.1, pieces: vec![piece] };
        self.0.show(&scene, place_of(place), window)
    }

    fn show_scene(&mut self, scene: &Scene, place: Place, window: (u32, u32)) -> Option<Result<(), String>> {
        // An app that comes back to a card can get another one.
        let is_mine = scene.card().is_none_or(|gpu| self.0.is_on(&gpu));
        is_mine.then(|| self.0.show(scene, place_of(place), window))
    }
}
