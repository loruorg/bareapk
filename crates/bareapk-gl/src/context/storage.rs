//! The pictures of the back end behind textures.

use std::sync::Arc;

use super::images::write_level;
use super::texture::{Content, Texture};
use super::{Context, Image, sampler::Sampling};
use crate::device::{self, Channel, Description, Device, Kind, Region, Sampled, SamplerState};
use crate::glsl::lower::BUFFER_TEXTURE_WIDTH;
use crate::glsl::types::{Dim, Sampler};
use crate::pixels::convert::{read_texel, write_texel};
use crate::pixels::format::{Base, Class, Format, Internal};

/// The form in which a new picture of this size keeps texels of a format. Cards take blocks only for a picture that is full of
/// them.
pub fn stored_format(i: &Internal, device: &dyn Device, kind: Kind, size: [u32; 2]) -> Format {
    match i.format.compressed() {
        Some(c) if !(device.keeps(c, kind) && c.fills(size)) => c.unpacked(i.srgb),
        _ => i.format,
    }
}

/// Whether a picture with the format `kept` can have texels of another one: they are the same, or blocks that were unpacked.
fn holds(kept: Format, i: &Internal) -> bool {
    kept == i.format || i.format.compressed().is_some_and(|c| c.unpacked(i.srgb) == kept)
}

/// Texels in another format.
pub fn converted(from: &Internal, to: &Internal, texels: &[u8]) -> Vec<u8> {
    let (read, write) = (from.format.bytes(), to.format.bytes());
    if read == 0 || write == 0 {
        return Vec::new();
    }
    let mut out = vec![0; texels.len() / read * write];
    for (a, b) in texels.chunks_exact(read).zip(out.chunks_exact_mut(write)) {
        let v = read_texel(from.format, a);
        let one = if from.format.class() == Class::Float { 1.0f32.to_bits() } else { 1 };
        let alpha = if from.base == Base::Rgb { one } else { v[3] };
        let v = match to.base {
            Base::Alpha => [alpha, 0, 0, one],
            Base::LuminanceAlpha => [v[0], alpha, 0, one],
            _ => [v[0], v[1], v[2], alpha],
        };
        write_texel(to.format, v, b);
    }
    out
}

/// Where the components of a texel come from, for a format and the wishes of the program.
fn order(base: Base, wishes: [Channel; 4]) -> [Channel; 4] {
    use Channel::{A, B, G, One, R, Zero};
    let own = match base {
        Base::Red => [R, Zero, Zero, One],
        Base::Rg => [R, G, Zero, One],
        Base::Rgb => [R, G, B, One],
        Base::Luminance => [R, R, R, One],
        Base::Alpha => [Zero, Zero, Zero, R],
        Base::LuminanceAlpha => [R, R, R, G],
        Base::Depth | Base::DepthStencil | Base::Stencil => return Channel::PLAIN,
        Base::Rgba => [R, G, B, A],
    };
    wishes.map(|c| match c {
        R => own[0],
        G => own[1],
        B => own[2],
        A => own[3],
        fixed => fixed,
    })
}

impl Content {
    /// Whether a level is a part of a picture.
    pub fn fits_store(
        &self,
        store: &dyn device::Texture,
        number: u32,
        level: &super::texture::Level,
        kind: Kind,
    ) -> bool {
        let d = store.description();
        let mut size = d.size(number.min(31));
        if kind == Kind::Cube {
            size[2] = 1;
        }
        number < d.levels
            && holds(d.format, &level.internal)
            && size == level.size
            && d.samples == level.samples
    }
}

/// Writes the texels of a texture that is a buffer into the buffer, after a shader has changed them as an image.
pub(super) fn write_buffer(own: &mut Content) {
    let (Some(part), Some(store)) = (&mut own.buffer, &own.store) else { return };
    let d = store.description();
    let texels = store.read(Region { level: 0, at: [0; 3], size: [d.width, d.height, 1] });
    let len = (part.texels() as usize * part.texel()).min(texels.len());
    let start = part.offset as usize;
    let mut to = part.buffer.data.write();
    to.change(start..start + len).copy_from_slice(&texels[..len]);
    part.version = to.version;
}

impl Context {
    /// The picture of a texture for a shader that reads and writes its texels by their numbers.
    pub(crate) fn prepare_stored(&self, texture: &Arc<Texture>) -> Option<Arc<dyn device::Texture>> {
        texture.content.lock().stored = true;
        self.prepare(texture)
    }

    /// The same for somebody who changes the texels.
    pub(super) fn prepare_to_change(&self, texture: &Arc<Texture>) -> Option<Arc<dyn device::Texture>> {
        let store = self.prepare(texture);
        texture.content.lock().note_texels();
        store
    }

    /// The picture of a texture with all its levels, made or changed when it is necessary. None when the texture has no
    /// level, or there is no memory.
    pub(crate) fn prepare(&self, texture: &Arc<Texture>) -> Option<Arc<dyn device::Texture>> {
        let mut own = texture.content.lock();
        own.join_samples(&*self.device);
        if own.buffer.is_some() {
            return self.prepare_buffer(&mut own);
        }
        let shape = texture.shape();
        if shape.external {
            return own.store.clone();
        }
        let kind = shape.kind;
        let faces = if kind == Kind::Cube { 6 } else { 1 };
        // A cube can start with any of its sides. The first level that exists decides the size of all others.
        let main = (0..faces).find(|f| own.levels[*f].iter().any(Option::is_some))?;
        let levels = (0..faces).map(|f| own.levels[f].len()).max().unwrap_or(0) as u32;
        let (first, level) = (0..levels).find_map(|i| own.level(main, i).map(|l| (i, l.clone())))?;
        if level.size.contains(&0) {
            return None;
        }
        let larger = |v: u32| v.checked_shl(first).unwrap_or(u32::MAX);
        let depth = match kind {
            Kind::D3 => larger(level.size[2]),
            Kind::Cube => 6,
            _ => level.size[2],
        };
        let (width, height) = (larger(level.size[0]), larger(level.size[1]));
        // A picture that began with texels stays so when the device changes to one that takes blocks. The blocks are gone.
        let began = own.store.as_ref().map(|s| s.description());
        let began =
            began.filter(|d| (d.width, d.height) == (width, height) && holds(d.format, &level.internal));
        let new = || stored_format(&level.internal, &*self.device, kind, [width, height]);
        let format = began.map_or_else(new, |d| d.format);
        let mut wanted = Description {
            kind,
            format,
            width,
            height,
            depth,
            levels: first + 1,
            samples: level.samples,
            target: level.internal.renderable,
            storage: own.stored,
        };
        let whole = wanted.clone();
        let belongs = |own: &Content, face: usize, i: u32| {
            own.level(face, i).is_some_and(|l| {
                let mut size = whole.size(i.min(31));
                if kind == Kind::Cube {
                    size[2] = 1;
                }
                l.size == size && holds(format, &l.internal)
            })
        };
        // The next level of a cube also starts with any side.
        let count = (first..levels).take_while(|i| (0..faces).any(|f| belongs(&own, f, *i))).last();
        let count = count.map_or(first + 1, |i| i + 1);
        let old = own.store.clone();
        let keeps = old.as_ref().is_some_and(|s| {
            let d = s.description();
            (d.format, d.width, d.height, d.depth, d.samples)
                == (format, wanted.width, wanted.height, wanted.depth, wanted.samples)
                && d.levels >= count
                && d.storage >= wanted.storage
        });
        let store = match old.clone().filter(|_| keeps) {
            Some(store) => store,
            None => {
                wanted.levels = if own.immutable > 0 {
                    own.immutable
                } else if count > 1 {
                    // More levels will follow.
                    Content::full_chain([wanted.width, wanted.height, wanted.depth], kind)
                } else {
                    1
                };
                let made = self.device.texture(wanted.clone()).ok()?;
                own.revision += 1;
                made
            }
        };
        for face in 0..faces {
            for i in first..count {
                if !belongs(&own, face, i) {
                    continue;
                }
                let Some(level) = own.levels[face][i as usize].as_mut() else { continue };
                let at = [0, 0, face as u32];
                let region = Region { level: i, at, size: level.size };
                if let Some(data) = level.data.take() {
                    write_level(&*store, region, &level.internal, &data);
                    continue;
                }
                let level = level.clone();
                if let Some(old) = old.as_ref().filter(|_| !keeps)
                    && own.fits_store(&**old, i, &level, kind)
                {
                    store.copy(region, old, region);
                }
            }
        }
        own.store = Some(store.clone());
        Some(store)
    }

    /// Brings the bytes of a buffer into the picture that stands for them.
    fn prepare_buffer(&self, own: &mut Content) -> Option<Arc<dyn device::Texture>> {
        let part = own.buffer.clone()?;
        self.bring_back(&part.buffer.data);
        let bytes = part.buffer.data.read();
        if part.version == bytes.version
            && let Some(store) = &own.store
        {
            return Some(store.clone());
        }
        let all = &bytes.bytes()[(part.offset as usize).min(bytes.len())..];
        let all = &all[..part.size.map_or(all.len(), |s| (s as usize).min(all.len()))];
        // Three numbers in the buffer are four in the picture.
        let (texel, packed) = (part.internal.format.bytes(), part.texel());
        let count = (all.len() / packed).max(1);
        let width = BUFFER_TEXTURE_WIDTH as usize;
        let rows = count.div_ceil(width);
        let mut texels = vec![0; width * rows * texel];
        if packed == texel {
            let len = all.len() / texel * texel;
            texels[..len].copy_from_slice(&all[..len]);
        } else {
            let one: [u8; 4] = if part.internal.format.class() == Class::Float {
                1.0f32.to_le_bytes()
            } else {
                1u32.to_le_bytes()
            };
            for (from, to) in all.chunks_exact(packed).zip(texels.chunks_exact_mut(texel)) {
                to[..packed].copy_from_slice(from);
                to[packed..].copy_from_slice(&one[..texel - packed]);
            }
        }
        let description = Description {
            kind: Kind::D2,
            format: part.internal.format,
            width: width as u32,
            height: rows as u32,
            depth: 1,
            levels: 1,
            samples: 1,
            target: false,
            storage: own.stored,
        };
        let keeps = own.store.as_ref().filter(|s| *s.description() == description).cloned();
        let store = match keeps {
            Some(store) => store,
            None => self.device.texture(description).ok()?,
        };
        store.write(Region { level: 0, at: [0; 3], size: [width as u32, rows as u32, 1] }, &texels);
        let version = bytes.version;
        drop(bytes);
        if let Some(part) = &mut own.buffer {
            part.version = version;
        }
        own.store = Some(store.clone());
        own.revision += 1;
        Some(store)
    }

    /// What a sampler of a program reads from a unit.
    pub(crate) fn sampled(&self, ty: Sampler, unit: usize) -> Sampled {
        let place = match (ty.dim, ty.array, ty.multisample) {
            _ if ty.external => 4,
            (Dim::D2, false, false) => 0,
            (Dim::Cube, false, _) => 1,
            (Dim::D3, ..) => 2,
            (Dim::D2, true, false) => 3,
            (Dim::D2, false, true) => 5,
            (Dim::D2, true, true) => 6,
            (Dim::Buffer, ..) => 7,
            (Dim::Cube, true, _) => 8,
        };
        let unit = unit.min(self.textures.units.len() - 1);
        let texture = self.textures.texture(unit, place);
        let nothing = Sampled {
            texture: None,
            first_level: 0,
            levels: 1,
            named_levels: 1,
            order: Channel::PLAIN,
            stencil: false,
            skip_srgb: false,
            state: SamplerState::default(),
            texels: 0,
        };
        let store = self.prepare(texture);
        let own = texture.content.lock();
        let set = self.textures.samplers[unit].object.as_ref().map(|s| *s.0.lock());
        let Sampling { state, decode_srgb, .. } = set.unwrap_or(own.sampling);
        let Some(store) = store else { return Sampled { state, ..nothing } };
        if let Some(part) = &own.buffer {
            let len = part.buffer.data.read().len() as u64;
            let bytes = part.size.unwrap_or(len.saturating_sub(part.offset));
            let texel = part.internal.format.bytes() as u64;
            let texel = if part.internal.base == Base::Rgb { texel / 4 * 3 } else { texel };
            let texels = (bytes / texel) as u32;
            let order = order(part.internal.base, Channel::PLAIN);
            return Sampled { texture: Some(store), order, state, texels, ..nothing };
        }
        let shape = texture.shape();
        let window =
            if shape.external || shape.multisample { Some((0, 1)) } else { own.complete(shape.kind, &state) };
        let Some((first_level, named_levels)) = window else { return Sampled { state, ..nothing } };
        let named_levels = named_levels.min(store.description().levels.saturating_sub(first_level)).max(1);
        let levels = if state.levels.is_some() { named_levels } else { 1 };
        let internal = own.level(0, first_level).map(|l| l.internal);
        let base = internal.map_or(Base::Rgba, |i| i.base);
        let mut state = state;
        let has_depth = matches!(base, Base::Depth | Base::DepthStencil) && !own.read_stencil;
        let is_float = internal
            .is_some_and(|i| matches!(i.name, crate::gl::DEPTH_COMPONENT32F | crate::gl::DEPTH32F_STENCIL8));
        if has_depth && !is_float {
            // Depths of 24 bits are floats here, but their border has the limits of the app's format.
            state.border = state.border.map(|v| f32::from_bits(v).clamp(0.0, 1.0).to_bits());
        }
        let [red, .., alpha] = state.border;
        match base {
            Base::Alpha => state.border[0] = alpha,
            Base::LuminanceAlpha => state.border = [red, alpha, red, alpha],
            _ => {}
        }
        Sampled {
            texture: Some(store),
            first_level,
            levels,
            named_levels,
            order: order(base, own.swizzle),
            stencil: own.read_stencil && base == Base::DepthStencil,
            skip_srgb: !decode_srgb,
            state,
            texels: 0,
        }
    }

    /// The picture of a texture, or of one side of a cube, for `eglCreateImage`.
    pub fn image_of_texture(&mut self, name: u32, side: Option<u32>) -> Option<Image> {
        let texture = self.shared.textures.lock().get(name)?;
        let kind = if side.is_some() { Kind::Cube } else { Kind::D2 };
        if texture.shape().kind != kind {
            return None;
        }
        let picture = self.prepare(&texture)?;
        let own = texture.content.lock();
        let internal = Some(own.level(side.unwrap_or(0) as usize, 0)?.internal);
        let Some(side) = side else { return Some(Image { picture, internal }) };
        // No back end shows one side of a cube as a picture of its own, so this is a copy.
        let cube = picture.description();
        let description = Description { kind: Kind::D2, depth: 1, levels: 1, target: true, ..cube.clone() };
        let (size, copy) = ([cube.width, cube.height, 1], self.device.texture(description).ok()?);
        let region = |layer| Region { level: 0, at: [0, 0, layer], size };
        copy.copy(region(0), &picture, region(side));
        Some(Image { picture: copy, internal })
    }

    pub fn image_of_renderbuffer(&mut self, name: u32) -> Option<Image> {
        let object = self.shared.renderbuffers.lock().get(name)?;
        let own = object.0.lock();
        own.as_ref().map(|s| Image { picture: s.store.clone(), internal: Some(s.internal) })
    }

    fn image(&self, name: u64) -> crate::api::Gl<Image> {
        self.images.0.lock().get(&name).cloned().ok_or(crate::api::Stop::Error(crate::gl::INVALID_VALUE))
    }

    /// `glEGLImageTargetTexture2DOES`
    pub(crate) fn image_target(&mut self, target: u32, image: u64) -> crate::api::Gl<()> {
        if !matches!(target, crate::gl::TEXTURE_2D | crate::gl::TEXTURE_EXTERNAL_OES) {
            return super::fail(crate::gl::INVALID_ENUM);
        }
        let image = self.image(image)?;
        self.set_external(target, Some(image));
        Ok(())
    }

    /// `glEGLImageTargetRenderbufferStorageOES`
    pub(crate) fn image_target_renderbuffer(&mut self, target: u32, image: u64) -> crate::api::Gl<()> {
        if target != crate::gl::RENDERBUFFER {
            return super::fail(crate::gl::INVALID_ENUM);
        }
        let Image { picture, internal } = self.image(image)?;
        let Some(object) = self.framebuffers.renderbuffer.object.clone() else {
            return super::fail(crate::gl::INVALID_OPERATION);
        };
        let d = picture.description();
        let internal = internal.or_else(|| crate::pixels::format::find(crate::gl::RGBA8));
        let Some(internal) = internal.filter(|i| i.renderable && d.target) else {
            return super::fail(crate::gl::INVALID_OPERATION);
        };
        let (width, height, samples) = (d.width, d.height, d.samples);
        let revision = device::next_target_number();
        *object.0.lock() =
            Some(super::framebuffer::Stored { internal, width, height, samples, store: picture, revision });
        Ok(())
    }

    /// Binds an external texture.
    pub fn bind_external(&mut self, name: u32) {
        // Only a texture of another kind refuses, and then the program sees the error at its next draw.
        let _ = self.bind_texture(crate::gl::TEXTURE_EXTERNAL_OES, name);
    }

    /// Binds an external texture and shows a picture in it. This makes the texture if the name is new.
    pub fn show_external(
        &mut self,
        name: u32,
        picture: Option<Arc<dyn device::Texture>>,
    ) -> crate::api::Gl<()> {
        self.bind_texture(crate::gl::TEXTURE_EXTERNAL_OES, name)?;
        let image = picture.map(|picture| Image { picture, internal: None });
        self.set_external(crate::gl::TEXTURE_EXTERNAL_OES, image);
        Ok(())
    }

    /// Puts a picture from outside behind a texture: a frame of a video, or an image of EGL.
    pub fn set_external(&mut self, target: u32, image: Option<Image>) -> bool {
        let Ok(texture) = self.texture_at(target) else { return false };
        let mut own = texture.content.lock();
        own.revision += 1;
        if let (false, Some(image)) = (texture.shape().external, &image) {
            // The texture has the size of the picture from now on.
            let d = image.picture.description();
            let internal = image.internal.or_else(|| crate::pixels::format::find(crate::gl::RGBA8));
            let Some(internal) = internal else { return false };
            let internal = Internal { format: d.format, ..internal };
            let level =
                super::texture::Level { internal, size: [d.width, d.height, 1], samples: 1, data: None };
            own.levels = Default::default();
            own.levels[0] = vec![Some(level)];
        }
        own.store = image.map(|i| i.picture);
        true
    }
}
