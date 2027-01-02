//! Framebuffer objects and renderbuffers.

use std::sync::Arc;

use parking_lot::Mutex;

use super::buffer::Bound;
use super::names::Names;
use super::samples::Samples;
use super::texture::Texture;
use super::{Context, DefaultFramebuffer, fail, positive};
use crate::api::{Gl, Stop};
use crate::device::{self, Attachment, Description, Kind, Target};
use crate::gl;
use crate::limits;
use crate::pixels::format::{self, Base, Class, Format, Internal};

#[derive(Default)]
pub struct Renderbuffer(pub Mutex<Option<Stored>>);

/// The pixels of a renderbuffer.
pub struct Stored {
    pub internal: Internal,
    pub width: u32,
    pub height: u32,
    pub samples: u32,
    pub store: Arc<dyn device::Texture>,
    pub revision: u64,
}

impl Renderbuffer {
    pub fn store(&self) -> Option<Arc<dyn device::Texture>> {
        self.0.lock().as_ref().map(|s| s.store.clone())
    }
}

/// What is at one place of a framebuffer.
#[derive(Clone)]
pub enum Attached {
    Texture { name: u32, texture: Arc<Texture>, level: u32, face: u32, layer: u32, all: bool, samples: u32 },
    Renderbuffer { name: u32, object: Arc<Renderbuffer> },
}

pub struct Framebuffer {
    pub colors: [Option<Attached>; limits::DRAW_BUFFERS],
    pub depth: Option<Attached>,
    pub stencil: Option<Attached>,
    pub draw_buffers: [u32; limits::DRAW_BUFFERS],
    pub read_buffer: u32,
    /// Width, height, layers, samples and fixed places, for a framebuffer without pictures.
    pub defaults: [u32; 5],
    /// The last target, and the numbers of the pictures that it was made for.
    cache: Option<(Vec<u64>, Arc<Target>)>,
    /// The samples that the last target has in place of textures.
    samples: Vec<Arc<Samples>>,
}

impl Default for Framebuffer {
    fn default() -> Self {
        let mut draw_buffers = [gl::NONE; limits::DRAW_BUFFERS];
        draw_buffers[0] = gl::COLOR_ATTACHMENT0;
        Self {
            colors: Default::default(),
            depth: None,
            stencil: None,
            draw_buffers,
            read_buffer: gl::COLOR_ATTACHMENT0,
            defaults: [0; 5],
            cache: None,
            samples: Vec::new(),
        }
    }
}

type Surface = Option<Arc<dyn DefaultFramebuffer>>;

pub struct Framebuffers {
    pub names: Names<Mutex<Framebuffer>>,
    pub draw: Bound<Mutex<Framebuffer>>,
    pub read: Bound<Mutex<Framebuffer>>,
    pub renderbuffer: Bound<Renderbuffer>,
    /// What stands for the number 0, to draw and to read.
    pub surfaces: (Surface, Surface),
    /// `glDrawBuffers` and `glReadBuffer` for the number 0.
    pub default_draw: u32,
    pub default_read: u32,
    /// The last target for colors without the curve of sRGB, and the number of the one that it comes from.
    without_srgb: Option<(u64, Arc<Target>)>,
}

impl Default for Framebuffers {
    fn default() -> Self {
        Self {
            names: Names::default(),
            draw: Bound::default(),
            read: Bound::default(),
            renderbuffer: Bound::default(),
            surfaces: (None, None),
            default_draw: gl::BACK,
            default_read: gl::BACK,
            without_srgb: None,
        }
    }
}

/// A picture that is read.
pub struct Picture {
    pub attachment: Attachment,
    pub internal: Internal,
    pub width: u32,
    pub height: u32,
    pub samples: u32,
    /// All pixels have their samples at the same places.
    pub fixed_places: bool,
}

impl Framebuffers {
    /// Surfaces have changed.
    pub fn forget(&mut self) {}

    /// Takes a texture that is deleted out of the framebuffers that are in use.
    pub fn drop_texture(&mut self, gone: &Arc<Texture>) {
        let is = |a: &Option<Attached>| matches!(a, Some(Attached::Texture { texture, .. }) if Arc::ptr_eq(texture, gone));
        self.drop_where(&is);
    }

    fn drop_where(&mut self, is: &dyn Fn(&Option<Attached>) -> bool) {
        for bound in [&self.draw, &self.read] {
            let Some(object) = &bound.object else { continue };
            let own = &mut *object.lock();
            for place in own.colors.iter_mut().chain([&mut own.depth, &mut own.stencil]) {
                if is(place) {
                    *place = None;
                }
            }
        }
    }
}

impl Context {
    /// The framebuffer object of a target. None is the surface.
    pub(crate) fn framebuffer(&self, target: u32) -> Gl<Option<Arc<Mutex<Framebuffer>>>> {
        match target {
            gl::FRAMEBUFFER => Ok(self.framebuffers.draw.object.clone()),
            gl::DRAW_FRAMEBUFFER if self.version >= 30 => Ok(self.framebuffers.draw.object.clone()),
            gl::READ_FRAMEBUFFER if self.version >= 30 => Ok(self.framebuffers.read.object.clone()),
            _ => fail(gl::INVALID_ENUM),
        }
    }

    pub(crate) fn bind_framebuffer(&mut self, target: u32, name: u32) -> Gl<()> {
        self.framebuffer(target)?;
        let object = (name != 0).then(|| self.framebuffers.names.get_or_make(name, Mutex::default));
        let bound = Bound { name, object };
        if target != gl::READ_FRAMEBUFFER {
            self.framebuffers.draw = bound.clone();
        }
        if target != gl::DRAW_FRAMEBUFFER {
            self.framebuffers.read = bound;
        }
        Ok(())
    }

    pub(crate) fn delete_framebuffers(&mut self, names: &[u32]) {
        for name in names {
            self.framebuffers.names.remove(*name);
            self.framebuffers.draw.drop_name(*name);
            self.framebuffers.read.drop_name(*name);
        }
    }

    pub(crate) fn bind_renderbuffer(&mut self, target: u32, name: u32) -> Gl<()> {
        if target != gl::RENDERBUFFER {
            return fail(gl::INVALID_ENUM);
        }
        let object =
            (name != 0).then(|| self.shared.renderbuffers.lock().get_or_make(name, Renderbuffer::default));
        self.framebuffers.renderbuffer = Bound { name, object };
        Ok(())
    }

    pub(crate) fn delete_renderbuffers(&mut self, names: &[u32]) {
        for name in names {
            let Some(gone) = self.shared.renderbuffers.lock().remove(*name) else { continue };
            self.framebuffers.renderbuffer.drop_name(*name);
            let is = |a: &Option<Attached>| matches!(a, Some(Attached::Renderbuffer { object, .. }) if Arc::ptr_eq(object, &gone));
            self.framebuffers.drop_where(&is);
        }
    }

    pub(crate) fn renderbuffer_storage(
        &mut self,
        target: u32,
        samples: i32,
        name: u32,
        size: [i32; 2],
    ) -> Gl<()> {
        if target != gl::RENDERBUFFER {
            return fail(gl::INVALID_ENUM);
        }
        let (width, height) = (positive(size[0])?, positive(size[1])?);
        let samples = positive(samples)?;
        let internal = format::find(name).filter(|i| i.renderable).ok_or(Stop::Error(gl::INVALID_ENUM))?;
        if width.max(height) as usize > self.most_pixels() {
            return fail(gl::INVALID_VALUE);
        }
        let whole = matches!(internal.format.class(), Class::Int | Class::Uint);
        if samples as usize > limits::SAMPLES || (samples > 1 && whole && self.version < 31) {
            return fail(gl::INVALID_OPERATION);
        }
        let Some(object) = self.framebuffers.renderbuffer.object.clone() else {
            return fail(gl::INVALID_OPERATION);
        };
        // One to three samples become four.
        let samples = if samples > 0 { limits::SAMPLES as u32 } else { 1 };
        let mut own = object.0.lock();
        let description = Description {
            kind: Kind::D2,
            format: internal.format,
            // Nobody can use one without pixels, but its size is known.
            width: width.max(1),
            height: height.max(1),
            depth: 1,
            levels: 1,
            samples,
            target: true,
            storage: false,
        };
        let store = self.device.texture(description).map_err(|_| Stop::Error(gl::OUT_OF_MEMORY))?;
        *own =
            Some(Stored { internal, width, height, samples, store, revision: device::next_target_number() });
        Ok(())
    }

    pub(crate) fn renderbuffer_parameter(&self, target: u32, what: u32) -> Gl<i32> {
        if target != gl::RENDERBUFFER {
            return fail(gl::INVALID_ENUM);
        }
        let Some(object) = &self.framebuffers.renderbuffer.object else { return fail(gl::INVALID_OPERATION) };
        let own = object.0.lock();
        let bits = |i: usize| own.as_ref().map_or(0, |s| s.internal.bits[i].into());
        Ok(match what {
            gl::RENDERBUFFER_WIDTH => own.as_ref().map_or(0, |s| s.width as i32),
            gl::RENDERBUFFER_HEIGHT => own.as_ref().map_or(0, |s| s.height as i32),
            gl::RENDERBUFFER_INTERNAL_FORMAT => {
                own.as_ref().map_or(gl::RGBA4 as i32, |s| s.internal.name as i32)
            }
            gl::RENDERBUFFER_SAMPLES => {
                own.as_ref().filter(|s| s.samples > 1).map_or(0, |s| s.samples as i32)
            }
            gl::RENDERBUFFER_RED_SIZE => bits(0),
            gl::RENDERBUFFER_GREEN_SIZE => bits(1),
            gl::RENDERBUFFER_BLUE_SIZE => bits(2),
            gl::RENDERBUFFER_ALPHA_SIZE => bits(3),
            gl::RENDERBUFFER_DEPTH_SIZE => bits(4),
            gl::RENDERBUFFER_STENCIL_SIZE => bits(5),
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    /// Puts something at a place of a framebuffer object.
    pub(crate) fn attach_to(&mut self, target: u32, place: u32, what: Option<Attached>) -> Gl<()> {
        let object = self.framebuffer(target)?;
        let color = place.wrapping_sub(gl::COLOR_ATTACHMENT0) as usize;
        let known = color < 32
            || matches!(place, gl::DEPTH_ATTACHMENT | gl::STENCIL_ATTACHMENT)
            || (place == gl::DEPTH_STENCIL_ATTACHMENT && self.version >= 30);
        if !known {
            return fail(gl::INVALID_ENUM);
        }
        let Some(object) = object else { return fail(gl::INVALID_OPERATION) };
        let mut own = object.lock();
        match place {
            gl::DEPTH_ATTACHMENT => own.depth = what,
            gl::STENCIL_ATTACHMENT => own.stencil = what,
            gl::DEPTH_STENCIL_ATTACHMENT => (own.depth, own.stencil) = (what.clone(), what),
            _ if color < limits::DRAW_BUFFERS => own.colors[color] = what,
            _ => return fail(gl::INVALID_OPERATION),
        }
        own.cache = None;
        Ok(())
    }

    pub(crate) fn framebuffer_renderbuffer(
        &mut self,
        target: u32,
        place: u32,
        kind: u32,
        name: u32,
    ) -> Gl<()> {
        if kind != gl::RENDERBUFFER && name != 0 {
            return fail(gl::INVALID_ENUM);
        }
        let what = if name == 0 {
            None
        } else {
            let object =
                self.shared.renderbuffers.lock().get(name).ok_or(Stop::Error(gl::INVALID_OPERATION))?;
            Some(Attached::Renderbuffer { name, object })
        };
        self.attach_to(target, place, what)
    }

    /// `glFramebufferTexture2D`
    pub(crate) fn framebuffer_texture(
        &mut self,
        target: u32,
        place: u32,
        kind: u32,
        name: u32,
        level: i32,
        samples: u32,
    ) -> Gl<()> {
        if name == 0 {
            return self.attach_to(target, place, None);
        }
        let face = kind.wrapping_sub(gl::TEXTURE_CUBE_MAP_POSITIVE_X);
        let wanted = if face < 6 { gl::TEXTURE_CUBE_MAP } else { kind };
        if !matches!(wanted, gl::TEXTURE_2D | gl::TEXTURE_CUBE_MAP | gl::TEXTURE_2D_MULTISAMPLE)
            || (wanted == gl::TEXTURE_CUBE_MAP && face >= 6)
        {
            return fail(gl::INVALID_ENUM);
        }
        let level = positive(level)?;
        let texture = self.shared.textures.lock().get(name).ok_or(Stop::Error(gl::INVALID_OPERATION))?;
        if texture.target() != wanted {
            return fail(gl::INVALID_OPERATION);
        }
        let most = (self.most_pixels() as u32).ilog2();
        if level > most || (level > 0 && texture.shape().multisample) {
            return fail(gl::INVALID_VALUE);
        }
        let face = if face < 6 { face } else { 0 };
        self.attach_to(
            target,
            place,
            Some(Attached::Texture { name, texture, level, face, layer: 0, all: false, samples }),
        )
    }

    /// `glFramebufferTextureLayer`, and `glFramebufferTexture` for all layers.
    pub(crate) fn framebuffer_layer(
        &mut self,
        target: u32,
        place: u32,
        name: u32,
        level: i32,
        layer: Option<i32>,
    ) -> Gl<()> {
        if name == 0 {
            return self.attach_to(target, place, None);
        }
        let unknown = if layer.is_none() { gl::INVALID_VALUE } else { gl::INVALID_OPERATION };
        let texture = self.shared.textures.lock().get(name).ok_or(Stop::Error(unknown))?;
        if texture.target() == gl::TEXTURE_BUFFER {
            return fail(gl::INVALID_OPERATION);
        }
        let kind = texture.shape().kind;
        let level = positive(level)?;
        let number = positive(layer.unwrap_or(0))?;
        if layer.is_some() && matches!(kind, Kind::D2 | Kind::Cube) {
            return fail(gl::INVALID_OPERATION);
        }
        let most = if kind == Kind::D3 { limits::TEXTURE_3D_SIZE } else { self.most_layers() };
        if number as usize >= most || level > (self.most_pixels() as u32).ilog2() {
            return fail(gl::INVALID_VALUE);
        }
        let all = layer.is_none() && kind != Kind::D2;
        let what = Attached::Texture { name, texture, level, face: 0, layer: number, all, samples: 0 };
        self.attach_to(target, place, Some(what))
    }

    /// The picture at a place, or the reason why the framebuffer is not complete.
    fn resolve(&self, a: &Attached) -> Result<Picture, u32> {
        const BAD: u32 = gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
        match a {
            Attached::Renderbuffer { object, .. } => {
                let own = object.0.lock();
                let s = own.as_ref().filter(|s| s.width > 0 && s.height > 0).ok_or(BAD)?;
                let attachment = Attachment::first(s.store.clone(), s.internal.base);
                let (width, height, samples) = (s.width, s.height, s.samples);
                Ok(Picture { attachment, internal: s.internal, width, height, samples, fixed_places: true })
            }
            Attached::Texture { texture, level, face, layer, all, samples: many, .. } => {
                let store = self.prepare(texture).ok_or(BAD)?;
                let own = texture.content.lock();
                let known = own.level(*face as usize, *level).ok_or(BAD)?;
                let kind = texture.shape().kind;
                let layers = if kind == Kind::Cube { 6 } else { known.size[2] };
                let good = *level < store.description().levels
                    && (*all || kind == Kind::Cube || *layer < known.size[2])
                    && own.fits_store(&*store, *level, known, kind);
                if !good {
                    return Err(BAD);
                }
                let attachment = Attachment {
                    level: *level,
                    layer: if *all { 0 } else { layer + face },
                    layers: if *all { layers } else { 1 },
                    ..Attachment::first(store.clone(), known.internal.base)
                };
                let [width, height, _] = known.size;
                let (internal, samples, fixed_places) = (known.internal, known.samples, own.fixed_places);
                drop(own);
                let plain = Picture { attachment, internal, width, height, samples, fixed_places };
                if *many > 1 { self.with_samples(texture, plain) } else { Ok(plain) }
            }
        }
    }

    /// Checks a framebuffer object and gives its pictures. `read` leaves out what `glDrawBuffers` says.
    pub(super) fn build_target(&self, own: &Framebuffer) -> Result<Target, u32> {
        let mut target = Target { colors: vec![None; limits::DRAW_BUFFERS], ..Target::default() };
        let mut size: Option<(u32, u32, u32, u32)> = None;
        let mut fixed = None;
        let mut take = |p: &Picture| -> Result<(), u32> {
            let own = (p.width, p.height, p.samples, p.attachment.layers);
            let known = *size.get_or_insert(own);
            if known.2 != own.2 || *fixed.get_or_insert(p.fixed_places) != p.fixed_places {
                return Err(gl::FRAMEBUFFER_INCOMPLETE_MULTISAMPLE);
            }
            if known.3 != own.3 {
                return Err(gl::FRAMEBUFFER_INCOMPLETE_LAYER_TARGETS);
            }
            if (known.0, known.1) != (own.0, own.1) {
                let old = self.version < 30;
                return Err(if old {
                    gl::FRAMEBUFFER_INCOMPLETE_DIMENSIONS
                } else {
                    gl::FRAMEBUFFER_UNSUPPORTED
                });
            }
            Ok(())
        };
        let color = |i: &Internal| {
            i.renderable && matches!(i.format.class(), Class::Float | Class::Int | Class::Uint)
        };
        for (i, a) in own.colors.iter().enumerate() {
            let Some(a) = a else { continue };
            let p = self.resolve(a)?;
            // Old formats of one component are no colors.
            if !color(&p.internal) {
                return Err(gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT);
            }
            take(&p)?;
            // No card draws into one picture at two places.
            let same = |a: &Attachment| {
                Arc::ptr_eq(&a.texture, &p.attachment.texture)
                    && (a.level, a.layer) == (p.attachment.level, p.attachment.layer)
            };
            if target.colors[..i].iter().flatten().any(same) {
                return Err(gl::FRAMEBUFFER_UNSUPPORTED);
            }
            target.colors[i] = Some(p.attachment);
        }
        if let Some(a) = &own.depth {
            let p = self.resolve(a)?;
            if !matches!(p.internal.base, Base::Depth | Base::DepthStencil) {
                return Err(gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT);
            }
            take(&p)?;
            target.depth = Some(p.attachment);
        }
        if let Some(a) = &own.stencil {
            let p = self.resolve(a)?;
            if !matches!(p.internal.base, Base::Stencil | Base::DepthStencil) {
                return Err(gl::FRAMEBUFFER_INCOMPLETE_ATTACHMENT);
            }
            take(&p)?;
            target.stencil = Some(p.attachment);
        }
        if let (Some(d), Some(s)) = (&target.depth, &target.stencil)
            && (!Arc::ptr_eq(&d.texture, &s.texture) || (d.level, d.layer) != (s.level, s.layer))
        {
            return Err(gl::FRAMEBUFFER_UNSUPPORTED);
        }
        let (width, height, samples, _) = match size {
            Some(size) => size,
            None if self.version >= 31 && own.defaults[0] > 0 && own.defaults[1] > 0 => {
                let [width, height, _, samples, _] = own.defaults;
                let samples = if samples > 1 { limits::SAMPLES as u32 } else { 1 };
                // The cards want a picture, so there is one that nobody can read.
                let description = Description {
                    kind: Kind::D2,
                    format: Format::R8,
                    width,
                    height,
                    depth: 1,
                    levels: 1,
                    samples,
                    target: true,
                    storage: false,
                };
                let made = self.device.texture(description).map_err(|_| gl::FRAMEBUFFER_UNSUPPORTED)?;
                let picture = Attachment::first(made, Base::Red);
                target.colors[0] = Some(picture);
                (width, height, samples, 1)
            }
            None => return Err(gl::FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT),
        };
        (target.width, target.height, target.samples) = (width, height, samples);
        target.number = device::next_target_number();
        Ok(target)
    }

    /// Numbers that change when the pictures of a framebuffer do.
    fn key(own: &Framebuffer) -> Vec<u64> {
        let all = own.colors.iter().chain([&own.depth, &own.stencil]);
        all.map(|a| match a {
            None => 0,
            Some(Attached::Texture { texture, .. }) => texture.content.lock().revision + 1,
            Some(Attached::Renderbuffer { object, .. }) => object.0.lock().as_ref().map_or(0, |s| s.revision),
        })
        .collect()
    }

    /// All pictures of a framebuffer object.
    fn whole_target(&self, object: &Arc<Mutex<Framebuffer>>) -> Result<Arc<Target>, u32> {
        let mut own = object.lock();
        let key = Self::key(&own);
        if let Some((known, target)) = &own.cache
            && *known == key
        {
            return Ok(target.clone());
        }
        let target = Arc::new(self.build_target(&own)?);
        // Making the pictures can have changed the numbers.
        own.samples = Self::samples_of(&own);
        own.cache = Some((Self::key(&own), target.clone()));
        Ok(target)
    }

    /// `glCheckFramebufferStatus`
    pub(crate) fn framebuffer_status(&mut self, target: u32) -> Gl<u32> {
        let object = self.framebuffer(target)?;
        Ok(match object {
            Some(object) => match self.whole_target(&object) {
                Ok(_) => gl::FRAMEBUFFER_COMPLETE,
                Err(status) => {
                    if status == gl::FRAMEBUFFER_UNSUPPORTED {
                        self.tell(
                            "missing: a framebuffer with pictures of different sizes, or with one picture at two \
                             places"
                                .into(),
                        );
                    }
                    status
                }
            },
            None => {
                let s = &self.framebuffers.surfaces;
                let surface = if target == gl::READ_FRAMEBUFFER { &s.1 } else { &s.0 };
                if surface.is_some() { gl::FRAMEBUFFER_COMPLETE } else { gl::FRAMEBUFFER_UNDEFINED }
            }
        })
    }

    /// What is drawn into, with only the colors that `glDrawBuffers` names.
    pub(crate) fn draw_target(&mut self) -> Gl<Arc<Target>> {
        let target = self.drawn_colors()?;
        let has_curve = |a: &Attachment| a.texture.description().format.is_srgb();
        if self.state.writes_srgb || !target.colors.iter().flatten().any(has_curve) {
            self.framebuffers.without_srgb = None;
            return Ok(target);
        }
        if let Some((number, known)) = &self.framebuffers.without_srgb
            && *number == target.number
        {
            return Ok(known.clone());
        }
        let mut own = (*target).clone();
        own.colors.iter_mut().flatten().for_each(|a| a.skip_srgb = true);
        own.number = device::next_target_number();
        let own = Arc::new(own);
        self.framebuffers.without_srgb = Some((target.number, own.clone()));
        Ok(own)
    }

    fn drawn_colors(&mut self) -> Gl<Arc<Target>> {
        let Some(object) = self.framebuffers.draw.object.clone() else {
            let surface = self.framebuffers.surfaces.0.clone();
            let target = surface.and_then(|s| s.target());
            let target = target.ok_or(Stop::Error(gl::INVALID_FRAMEBUFFER_OPERATION))?;
            if self.framebuffers.default_draw != gl::NONE {
                return Ok(target);
            }
            let colors = vec![None; target.colors.len()];
            return Ok(Arc::new(Target {
                colors,
                number: device::next_target_number(),
                ..(*target).clone()
            }));
        };
        let whole = self.whole_target(&object).map_err(|_| Stop::Error(gl::INVALID_FRAMEBUFFER_OPERATION))?;
        let buffers = {
            let own = object.lock();
            own.samples.iter().for_each(|s| s.draw(&*self.device));
            own.draw_buffers
        };
        let hidden = (0..limits::DRAW_BUFFERS).any(|i| whole.colors[i].is_some() && buffers[i] == gl::NONE);
        if !hidden {
            return Ok(whole);
        }
        let mut target = (*whole).clone();
        for (color, buffer) in target.colors.iter_mut().zip(buffers) {
            if buffer == gl::NONE {
                *color = None;
            }
        }
        target.number = device::next_target_number();
        Ok(Arc::new(target))
    }

    /// What is read from, and the number of the color in it.
    pub(crate) fn read_target(&mut self) -> Gl<(Arc<Target>, Option<usize>)> {
        let bad = Stop::Error(gl::INVALID_FRAMEBUFFER_OPERATION);
        let Some(object) = self.framebuffers.read.object.clone() else {
            let surface = self.framebuffers.surfaces.1.clone();
            let color = (self.framebuffers.default_read != gl::NONE).then_some(0);
            return Ok((surface.and_then(|s| s.target()).ok_or(bad)?, color));
        };
        let mut whole = self.whole_target(&object).map_err(|_| bad)?;
        let read = {
            let own = object.lock();
            if !own.samples.is_empty() {
                whole = Arc::new(self.joined_target(&own)?);
            }
            own.read_buffer
        };
        let color = read.checked_sub(gl::COLOR_ATTACHMENT0).map(|i| i as usize);
        Ok((whole, color.filter(|_| read != gl::NONE)))
    }

    /// The color that is read, with one sample for each pixel.
    pub(crate) fn read_picture(&mut self) -> Gl<Picture> {
        let (target, color) = self.read_target()?;
        let color = color.ok_or(Stop::Error(gl::INVALID_OPERATION))?;
        let attachment = target.colors.get(color).cloned().flatten();
        let attachment = attachment.ok_or(Stop::Error(gl::INVALID_OPERATION))?;
        let internal = match &self.framebuffers.read.object {
            Some(object) => {
                let own = object.lock().colors[color].clone().ok_or(Stop::Error(gl::INVALID_OPERATION))?;
                self.resolve(&own).map_err(|_| Stop::Error(gl::INVALID_FRAMEBUFFER_OPERATION))?.internal
            }
            None => {
                let name = if attachment.base == Base::Rgb { gl::RGB8 } else { gl::RGBA8 };
                format::find(name).ok_or(Stop::Error(gl::INVALID_OPERATION))?
            }
        };
        let (width, height, samples) = (target.width, target.height, target.samples);
        if samples <= 1 {
            return Ok(Picture { attachment, internal, width, height, samples, fixed_places: true });
        }
        if self.framebuffers.read.object.is_some() {
            return fail(gl::INVALID_OPERATION);
        }
        // The samples of a surface are put together first.
        let single = self.single(&target, color)?;
        Ok(Picture { attachment: single, internal, width, height, samples: 1, fixed_places: true })
    }

    /// A color of a target with one sample for each pixel.
    fn single(&self, target: &Arc<Target>, color: usize) -> Gl<Attachment> {
        let from = target.colors[color].as_ref().ok_or(Stop::Error(gl::INVALID_OPERATION))?;
        let mut description = from.texture.description().clone();
        (description.samples, description.levels, description.depth) = (1, 1, 1);
        let texture = self.device.texture(description).map_err(|_| Stop::Error(gl::OUT_OF_MEMORY))?;
        let attachment = Attachment::first(texture, from.base);
        let to = Target {
            colors: vec![Some(attachment.clone())],
            width: target.width,
            height: target.height,
            samples: 1,
            number: device::next_target_number(),
            ..Target::default()
        };
        let whole = [0, 0, target.width as i32, target.height as i32];
        self.device.blit(&device::Blit {
            from: target,
            color,
            to: &to,
            source: whole,
            place: whole,
            scissor: device::Rect::new(0, 0, whole[2], whole[3]),
            colors: 1,
            depth: false,
            stencil: false,
            smooth: false,
        });
        Ok(attachment)
    }

    pub(crate) fn draw_buffers(&mut self, list: &[u32]) -> Gl<()> {
        if list.len() > limits::DRAW_BUFFERS {
            return fail(gl::INVALID_VALUE);
        }
        let known = |b: &u32| {
            matches!(*b, gl::NONE | gl::BACK)
                || (gl::COLOR_ATTACHMENT0..gl::COLOR_ATTACHMENT0 + 32).contains(b)
        };
        if !list.iter().all(known) {
            return fail(gl::INVALID_ENUM);
        }
        let Some(object) = &self.framebuffers.draw.object else {
            if list.len() != 1 || !matches!(list[0], gl::NONE | gl::BACK) {
                return fail(gl::INVALID_OPERATION);
            }
            self.framebuffers.default_draw = list[0];
            return Ok(());
        };
        let good = |(i, b): (usize, &u32)| *b == gl::NONE || *b == gl::COLOR_ATTACHMENT0 + i as u32;
        if !list.iter().enumerate().all(good) {
            return fail(gl::INVALID_OPERATION);
        }
        let mut own = object.lock();
        own.draw_buffers = [gl::NONE; limits::DRAW_BUFFERS];
        own.draw_buffers[..list.len()].copy_from_slice(list);
        Ok(())
    }

    pub(crate) fn read_buffer(&mut self, buffer: u32) -> Gl<()> {
        let color = buffer.wrapping_sub(gl::COLOR_ATTACHMENT0);
        if !matches!(buffer, gl::NONE | gl::BACK) && color >= 32 {
            return fail(gl::INVALID_ENUM);
        }
        match &self.framebuffers.read.object {
            None if color < 32 => fail(gl::INVALID_OPERATION),
            None => {
                self.framebuffers.default_read = buffer;
                Ok(())
            }
            Some(_) if buffer == gl::BACK || (color < 32 && color as usize >= limits::DRAW_BUFFERS) => {
                fail(gl::INVALID_OPERATION)
            }
            Some(object) => {
                object.lock().read_buffer = buffer;
                Ok(())
            }
        }
    }

    pub(crate) fn framebuffer_parameter(&mut self, target: u32, what: u32, value: Option<i32>) -> Gl<i32> {
        let object = self.framebuffer(target)?;
        let (place, most) = match what {
            gl::FRAMEBUFFER_DEFAULT_WIDTH => (0, self.most_pixels()),
            gl::FRAMEBUFFER_DEFAULT_HEIGHT => (1, self.most_pixels()),
            gl::FRAMEBUFFER_DEFAULT_LAYERS if self.version >= 32 => (2, self.most_layers()),
            gl::FRAMEBUFFER_DEFAULT_SAMPLES => (3, limits::SAMPLES),
            gl::FRAMEBUFFER_DEFAULT_FIXED_SAMPLE_LOCATIONS => (4, 1),
            _ => return fail(gl::INVALID_ENUM),
        };
        let Some(object) = object else { return fail(gl::INVALID_OPERATION) };
        let mut own = object.lock();
        if let Some(value) = value {
            if value < 0 || value as usize > most {
                return fail(gl::INVALID_VALUE);
            }
            own.defaults[place] = value as u32;
            own.cache = None;
        }
        Ok(own.defaults[place] as i32)
    }

    pub(crate) fn attachment_parameter(&mut self, target: u32, place: u32, what: u32) -> Gl<i32> {
        let object = self.framebuffer(target)?;
        let color = place.wrapping_sub(gl::COLOR_ATTACHMENT0) as usize;
        let bits_of = |i: usize, bits: [u8; 6]| i32::from(bits[i]);
        let part = match what {
            gl::FRAMEBUFFER_ATTACHMENT_RED_SIZE => Some(0),
            gl::FRAMEBUFFER_ATTACHMENT_GREEN_SIZE => Some(1),
            gl::FRAMEBUFFER_ATTACHMENT_BLUE_SIZE => Some(2),
            gl::FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE => Some(3),
            gl::FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE => Some(4),
            gl::FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE => Some(5),
            _ => None,
        };
        let Some(object) = object else {
            if self.version < 30 {
                return fail(gl::INVALID_OPERATION);
            }
            if !matches!(place, gl::BACK | gl::DEPTH | gl::STENCIL) {
                return fail(gl::INVALID_ENUM);
            }
            let s = &self.framebuffers.surfaces;
            let surface = if target == gl::READ_FRAMEBUFFER { &s.1 } else { &s.0 };
            let bits = surface.as_ref().map_or([0; 6], |s| s.bits());
            let there = match place {
                gl::BACK => true,
                gl::DEPTH => bits[4] > 0,
                _ => bits[5] > 0,
            };
            return match (what, part) {
                (gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, _) => {
                    Ok(if there { gl::FRAMEBUFFER_DEFAULT as i32 } else { gl::NONE as i32 })
                }
                (_, Some(i)) => Ok(bits_of(i, bits)),
                (gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING, _) => Ok(gl::LINEAR as i32),
                (gl::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE, _) => Ok(gl::UNSIGNED_NORMALIZED as i32),
                _ => fail(gl::INVALID_ENUM),
            };
        };
        let own = object.lock();
        let found = match place {
            gl::DEPTH_ATTACHMENT => own.depth.clone(),
            gl::STENCIL_ATTACHMENT => own.stencil.clone(),
            gl::DEPTH_STENCIL_ATTACHMENT if self.version >= 30 => {
                let name = |a: &Option<Attached>| match a {
                    Some(Attached::Texture { name, .. } | Attached::Renderbuffer { name, .. }) => *name,
                    None => 0,
                };
                if name(&own.depth) != name(&own.stencil) {
                    return fail(gl::INVALID_OPERATION);
                }
                own.depth.clone()
            }
            _ if color < limits::DRAW_BUFFERS => own.colors[color].clone(),
            _ if color < 32 => return fail(gl::INVALID_OPERATION),
            _ => return fail(gl::INVALID_ENUM),
        };
        drop(own);
        let Some(found) = found else {
            return match what {
                gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE => Ok(gl::NONE as i32),
                gl::FRAMEBUFFER_ATTACHMENT_OBJECT_NAME if self.version >= 30 => Ok(0),
                _ => fail(if self.version >= 30 { gl::INVALID_OPERATION } else { gl::INVALID_ENUM }),
            };
        };
        if let Some(i) = part {
            return Ok(self.resolve(&found).map_or(0, |p| bits_of(i, p.internal.bits)));
        }
        if matches!(
            what,
            gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING | gl::FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE
        ) {
            let internal = self.resolve(&found).map(|p| p.internal).ok();
            if what == gl::FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING {
                return Ok(if internal.is_some_and(|i| i.srgb) {
                    gl::SRGB as i32
                } else {
                    gl::LINEAR as i32
                });
            }
            if place == gl::DEPTH_STENCIL_ATTACHMENT {
                return fail(gl::INVALID_OPERATION);
            }
            let float = internal.is_some_and(|i| i.is_float());
            return Ok(match internal.map(|i| i.format.class()) {
                None => gl::NONE,
                Some(Class::Int) => gl::INT,
                Some(Class::Uint | Class::Stencil) => gl::UNSIGNED_INT,
                _ if float => gl::FLOAT,
                _ => gl::UNSIGNED_NORMALIZED,
            } as i32);
        }
        match (&found, what) {
            (Attached::Renderbuffer { .. }, gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE) => {
                Ok(gl::RENDERBUFFER as i32)
            }
            (Attached::Texture { .. }, gl::FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE) => Ok(gl::TEXTURE as i32),
            (
                Attached::Renderbuffer { name, .. } | Attached::Texture { name, .. },
                gl::FRAMEBUFFER_ATTACHMENT_OBJECT_NAME,
            ) => Ok(*name as i32),
            (Attached::Texture { level, .. }, gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL) => Ok(*level as i32),
            (Attached::Texture { texture, face, .. }, gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE) => {
                let cube = texture.shape().kind == Kind::Cube;
                Ok(if cube { (gl::TEXTURE_CUBE_MAP_POSITIVE_X + face) as i32 } else { 0 })
            }
            (Attached::Texture { layer, .. }, gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER) => Ok(*layer as i32),
            (Attached::Texture { all, .. }, gl::FRAMEBUFFER_ATTACHMENT_LAYERED) => Ok((*all).into()),
            (Attached::Texture { samples, .. }, gl::FRAMEBUFFER_ATTACHMENT_TEXTURE_SAMPLES_EXT) => {
                Ok(if *samples > 1 { limits::SAMPLES as i32 } else { 0 })
            }
            _ => fail(gl::INVALID_ENUM),
        }
    }
}
