//! `SurfaceTexture`: the newest picture of a surface as an external texture.

use std::sync::Arc;

use bareapk_gl::device::Texture;
use bareapk_vm::Vm;

use super::of;
use crate::natives::view::surface::Layer;
use crate::screen::Content;

/// The texture that shows the pictures of a surface.
#[derive(Default)]
pub(crate) struct Attached {
    /// The name in the context. None while the `SurfaceTexture` belongs to no context.
    name: Option<u32>,
    /// The number of the picture that the texture has.
    seen: u64,
    /// The time of that picture in nanoseconds.
    time: i64,
    /// Memory of the last picture that came from outside of OpenGL.
    memory: Option<Arc<dyn Texture>>,
}

impl Attached {
    /// Without a name, the texture belongs to no context yet. Whoever has one takes the pictures of the layer one by one.
    pub fn new(name: Option<u32>, layer: &Layer) -> Self {
        layer.set_queue(name.is_some());
        Self { name, ..Self::default() }
    }

    /// Gives the texture to the context of this thread. False without a context, or when there is a texture already.
    pub fn attach(&mut self, vm: &Arc<Vm>, layer: &Layer, name: u32) -> bool {
        if self.name.is_some() || of(vm).egl.current_context() == 0 {
            return false;
        }
        layer.set_queue(true);
        self.name = Some(name);
        self.seen = 0;
        true
    }

    /// Deletes the texture. False without a context.
    pub fn detach(&mut self, vm: &Arc<Vm>, layer: &Layer) -> bool {
        let gl = of(vm);
        let Some(name) = self.name else { return false };
        if gl.egl.with_context(|c| c.delete_textures(&[name])).is_none() {
            return false;
        }
        layer.set_queue(false);
        *self = Self::default();
        true
    }

    pub fn time(&self) -> i64 {
        self.time
    }

    /// Binds the texture and shows the next picture in it. False without a context.
    pub fn update(&mut self, vm: &Arc<Vm>, layer: &Layer) -> bool {
        let gl = of(vm);
        let Some(name) = self.name.filter(|_| gl.egl.current_context() != 0) else { return false };
        let number = layer.state.lock().frames;
        // One from before this texture took them one by one, the same as before, or none yet.
        let newest = || layer.dated().filter(|_| number != self.seen);
        let Some((content, time)) = layer.next_queued().or_else(newest) else {
            return gl.egl.with_context(|c| c.bind_external(name)).is_some();
        };
        let picture = match content {
            Content::Card(card) => gl.egl.upright(&card.frame),
            Content::Memory(p) => {
                let made = gl.egl.renewed_picture(self.memory.take(), p.width, p.height, &p.look());
                self.memory = made.clone().ok();
                made
            }
        };
        let Ok(picture) = picture else { return false };
        (self.seen, self.time) = (number, time);
        gl.egl.with_context(|c| c.show_external(name, Some(picture))).is_some_and(|r| r.is_ok())
    }

    /// Takes the picture out of the texture.
    pub fn release(&mut self, vm: &Arc<Vm>) {
        self.memory = None;
        if let Some(name) = self.name {
            let _ = of(vm).egl.with_context(|c| c.show_external(name, None));
        }
    }
}
