//! `GL_EXT_multisampled_render_to_texture`: an app draws with several samples for each pixel into a texture that has one. The samples
//! have a picture of their own behind the texture. They are put together when somebody reads the texture.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use super::framebuffer::{Attached, Framebuffer, Picture};
use super::texture::{Content, Texture};
use super::{Context, fail};
use crate::api::{Gl, Stop};
use crate::device::{self, Attachment, Blit, Description, Kind, Rect, Target};
use crate::gl;
use crate::limits;
use crate::pixels::format::Class;

/// The samples behind one level of a texture.
pub struct Samples {
    /// The place in the texture.
    texel: Attachment,
    many: Arc<dyn device::Texture>,
    /// A draw has changed the samples since they were put together.
    is_newer: AtomicBool,
    /// The texture has other texels than the samples.
    is_older: AtomicBool,
}

impl Samples {
    /// A target with one of the two pictures.
    fn target(&self, many: bool) -> Target {
        let d = self.texel.texture.description();
        let [width, height, _] = d.size(self.texel.level);
        let a = if many {
            Attachment { texture: self.many.clone(), level: 0, layer: 0, ..self.texel.clone() }
        } else {
            self.texel.clone()
        };
        let samples = if many { limits::SAMPLES as u32 } else { 1 };
        let number = device::next_target_number();
        let target = Target { width, height, samples, number, ..Target::default() };
        match d.format.class() {
            Class::Depth => {
                Target { stencil: d.format.has_stencil().then(|| a.clone()), depth: Some(a), ..target }
            }
            Class::Stencil => Target { stencil: Some(a), ..target },
            _ => Target { colors: vec![Some(a)], ..target },
        }
    }

    fn copy(&self, device: &dyn device::Device, to_many: bool) {
        let (from, to) = (self.target(!to_many), self.target(to_many));
        let all = [0, 0, to.width as i32, to.height as i32];
        let (colors, depth, stencil) =
            (u8::from(!to.colors.is_empty()), to.depth.is_some(), to.stencil.is_some());
        device.blit(&Blit {
            from: &from,
            color: 0,
            to: &to,
            source: all,
            place: all,
            scissor: Rect::new(0, 0, all[2], all[3]),
            colors,
            depth,
            stencil,
            smooth: false,
        });
    }

    /// Somebody draws into the samples now.
    pub fn draw(&self, device: &dyn device::Device) {
        if self.is_older.swap(false, Relaxed) {
            self.copy(device, true);
        }
        self.is_newer.store(true, Relaxed);
    }
}

impl Content {
    /// Puts the samples of the last draws together in the texture.
    pub(super) fn join_samples(&self, device: &dyn device::Device) {
        if let Some(samples) = self.samples.as_ref().filter(|s| s.is_newer.swap(false, Relaxed)) {
            samples.copy(device, false);
        }
    }

    /// The texels are other ones now.
    pub(super) fn note_texels(&self) {
        if let Some(samples) = &self.samples {
            samples.is_older.store(true, Relaxed);
        }
    }
}

impl Context {
    /// `glFramebufferTexture2DMultisampleEXT`
    #[allow(clippy::too_many_arguments)] // They are those of OpenGL.
    pub(crate) fn framebuffer_texture_samples(
        &mut self,
        target: u32,
        place: u32,
        kind: u32,
        name: u32,
        level: i32,
        samples: i32,
    ) -> Gl<()> {
        if !(0..=limits::SAMPLES as i32).contains(&samples) {
            return fail(gl::INVALID_VALUE);
        }
        self.framebuffer_texture(target, place, kind, name, level, samples as u32)
    }

    /// The samples behind a place in a texture, in the form of a picture for a framebuffer.
    pub(super) fn with_samples(&self, texture: &Texture, plain: Picture) -> Result<Picture, u32> {
        let mut own = texture.content.lock();
        let texel = plain.attachment.clone();
        let is_same = |s: &&Arc<Samples>| {
            Arc::ptr_eq(&s.texel.texture, &texel.texture)
                && (s.texel.level, s.texel.layer) == (texel.level, texel.layer)
        };
        if own.samples.as_ref().filter(is_same).is_none() {
            own.join_samples(&*self.device);
            let d = texel.texture.description();
            let description = Description {
                kind: Kind::D2,
                format: d.format,
                width: plain.width,
                height: plain.height,
                depth: 1,
                levels: 1,
                samples: limits::SAMPLES as u32,
                target: true,
                storage: false,
            };
            let many = self.device.texture(description).map_err(|_| gl::FRAMEBUFFER_UNSUPPORTED)?;
            let (is_newer, is_older) = (AtomicBool::new(false), AtomicBool::new(true));
            own.samples = Some(Arc::new(Samples { texel: texel.clone(), many, is_newer, is_older }));
            // Other framebuffers with this texture have the samples of before.
            own.revision += 1;
        }
        let many = own.samples.as_ref().map_or(texel.texture, |s| s.many.clone());
        let attachment = Attachment { texture: many, level: 0, layer: 0, ..plain.attachment };
        Ok(Picture { attachment, samples: limits::SAMPLES as u32, ..plain })
    }

    /// The samples that stand for textures in a framebuffer.
    pub(super) fn samples_of(own: &Framebuffer) -> Vec<Arc<Samples>> {
        let all = own.colors.iter().chain([&own.depth, &own.stencil]).flatten();
        let textures = all.filter_map(|a| match a {
            Attached::Texture { texture, samples, .. } if *samples > 1 => {
                texture.content.lock().samples.clone()
            }
            _ => None,
        });
        textures.collect()
    }

    /// What is read from a framebuffer whose draws have several samples: the textures, without what has no picture with one.
    pub(super) fn joined_target(&self, own: &Framebuffer) -> Gl<Target> {
        let bad = |_| Stop::Error(gl::INVALID_FRAMEBUFFER_OPERATION);
        let plain = |a: &Option<Attached>| match a {
            Some(Attached::Texture { name, texture, level, face, layer, all, .. }) => {
                Some(Attached::Texture {
                    name: *name,
                    texture: texture.clone(),
                    level: *level,
                    face: *face,
                    layer: *layer,
                    all: *all,
                    samples: 0,
                })
            }
            _ => None,
        };
        let joined = Framebuffer {
            colors: std::array::from_fn(|i| plain(&own.colors[i])),
            depth: plain(&own.depth),
            stencil: plain(&own.stencil),
            ..Framebuffer::default()
        };
        self.build_target(&joined).map_err(bad)
    }
}
