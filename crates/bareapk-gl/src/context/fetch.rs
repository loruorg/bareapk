//! Colors of the target for shaders that read them, see [`crate::glsl::rewrite`]. No card reads the picture that it draws into, so the
//! shader gets a copy of it.

use std::sync::Arc;

use super::program::Executable;
use super::{Context, fail};
use crate::api::Gl;
use crate::device::{
    self, Attachment, Blit, Channel, Description, Kind, Rect, Sampled, SamplerState, Target, Texture,
};
use crate::gl;
use crate::pixels::format::Base;

/// Copies that wait for the next draw.
const KEPT: usize = 4;

impl Context {
    /// Puts copies of the colors in the place of the samplers that stand for them. They go back with [`Self::take_last_colors`].
    pub(super) fn give_last_colors(
        &self,
        e: &Executable,
        target: &Target,
        area: Rect,
        samplers: &mut [Sampled],
    ) -> Gl<Vec<Arc<dyn Texture>>> {
        let mut out = Vec::new();
        for (slot, given) in e.linked.samplers.iter().zip(samplers) {
            let Some(color) = slot.last.map(usize::from) else { continue };
            // A color that the target lacks has no meaning.
            let Some(from) = target.colors.get(color).and_then(Option::as_ref) else { continue };
            let Some(copy) = self.copy_color(target, color, from, area) else {
                return fail(gl::OUT_OF_MEMORY);
            };
            let order = match from.base {
                Base::Rgb => [Channel::R, Channel::G, Channel::B, Channel::One],
                _ => Channel::PLAIN,
            };
            *given = Sampled {
                texture: Some(copy.clone()),
                first_level: 0,
                levels: 1,
                named_levels: 1,
                order,
                stencil: false,
                skip_srgb: false,
                state: SamplerState::default(),
                texels: 0,
            };
            out.push(copy);
        }
        Ok(out)
    }

    pub(super) fn take_last_colors(&self, copies: Vec<Arc<dyn Texture>>) {
        if !copies.is_empty() {
            let mut kept = self.shared.last_colors.lock();
            kept.extend(copies);
            let old = kept.len().saturating_sub(KEPT);
            kept.drain(..old);
        }
    }

    /// The pixels of an area with one sample for each.
    fn copy_color(
        &self,
        target: &Target,
        color: usize,
        from: &Attachment,
        area: Rect,
    ) -> Option<Arc<dyn Texture>> {
        let (width, height) = (target.width, target.height);
        let wanted = Description {
            kind: Kind::D2,
            format: from.texture.description().format,
            width,
            height,
            depth: 1,
            levels: 1,
            samples: 1,
            target: true,
            storage: false,
        };
        let known = {
            let mut kept = self.shared.last_colors.lock();
            let place = kept.iter().position(|t| *t.description() == wanted);
            place.map(|i| kept.swap_remove(i))
        };
        let copy = match known {
            Some(copy) => copy,
            None => self.device.texture(wanted).ok()?,
        };
        let attachment = Attachment { texture: copy.clone(), level: 0, layer: 0, layers: 1, base: from.base };
        let number = device::next_target_number();
        let to =
            Target { colors: vec![Some(attachment)], width, height, samples: 1, number, ..Target::default() };
        let whole = [0, 0, width as i32, height as i32];
        self.device.blit(&Blit {
            from: target,
            color,
            to: &to,
            source: whole,
            place: whole,
            scissor: area,
            colors: 1,
            depth: false,
            stencil: false,
            smooth: false,
        });
        Some(copy)
    }
}
