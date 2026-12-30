//! `glInvalidateFramebuffer`: the app does not need some pictures any more.

use super::{Context, fail};
use crate::api::Gl;
use crate::gl;

impl Context {
    pub(crate) fn invalidate(&mut self, target: u32, places: &[u32], whole: bool) -> Gl<()> {
        let object = self.framebuffer(target)?;
        let (mut colors, mut depth, mut stencil) = (0u8, false, false);
        for place in places {
            let color = place.wrapping_sub(gl::COLOR_ATTACHMENT0);
            match (*place, object.is_some()) {
                (gl::COLOR, false) => colors |= 1,
                (gl::DEPTH, false) | (gl::DEPTH_ATTACHMENT, true) => depth = true,
                (gl::STENCIL, false) | (gl::STENCIL_ATTACHMENT, true) => stencil = true,
                (gl::DEPTH_STENCIL_ATTACHMENT, true) => (depth, stencil) = (true, true),
                (_, true) if color < 8 => colors |= 1 << color,
                (_, true) if color < 32 => return fail(gl::INVALID_OPERATION),
                _ => return fail(gl::INVALID_ENUM),
            }
        }
        if whole && let Ok(target) = self.draw_target() {
            self.device.discard(&target, colors, depth, stencil);
        }
        Ok(())
    }
}
