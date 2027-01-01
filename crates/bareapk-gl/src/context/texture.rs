//! Texture objects: units, settings, and which levels a texture has.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use parking_lot::Mutex;

use super::buffer::{Bound, BufferObject};
use super::sampler::{SamplerObject, Sampling, Setting};
use super::{Context, fail};
use crate::api::{Gl, Stop};
use crate::device::{self, Channel, Filter, Kind, Wrap};
use crate::gl;
use crate::limits;
use crate::pixels::format::{Base, Class, Internal};

/// One level of a texture, or of one side of a cube.
#[derive(Clone, Debug)]
pub struct Level {
    pub internal: Internal,
    /// Width, height, and depth or layers.
    pub size: [u32; 3],
    pub samples: u32,
    /// The texels, while they are not in the picture of the back end.
    pub data: Option<Vec<u8>>,
}

pub struct Content {
    /// For each side of a cube, or once.
    pub levels: [Vec<Option<Level>>; 6],
    pub store: Option<Arc<dyn device::Texture>>,
    /// The levels that `glTexStorage...` made, or 0.
    pub immutable: u32,
    pub sampling: Sampling,
    pub base_level: u32,
    pub max_level: u32,
    pub swizzle: [Channel; 4],
    pub read_stencil: bool,
    pub automatic_levels: bool,
    pub image_format: u32,
    /// All pixels have their samples at the same places.
    pub fixed_places: bool,
    /// The part for `glDrawTex...` of version 1.1.
    pub crop: [i32; 4],
    /// The texels of a texture that is a buffer.
    pub buffer: Option<BufferPart>,
    /// Changes when another picture stands behind the texture.
    pub revision: u64,
    /// Shaders write into it without drawing, which some back ends must know when they make the picture.
    pub stored: bool,
    /// Draws into it have several samples for each pixel.
    pub samples: Option<Arc<super::samples::Samples>>,
}

#[derive(Clone)]
pub struct BufferPart {
    pub name: u32,
    pub buffer: Arc<BufferObject>,
    pub internal: Internal,
    pub offset: u64,
    pub size: Option<u64>,
    /// The version of the bytes that are in the picture.
    pub version: u64,
}

impl BufferPart {
    /// Bytes of one texel in the buffer. Three numbers there are four in the picture.
    pub fn texel(&self) -> usize {
        let texel = self.internal.format.bytes();
        if self.internal.base == Base::Rgb { texel / 4 * 3 } else { texel }
    }

    pub fn texels(&self) -> u32 {
        (self.bytes() / self.texel().max(1) as u64).min(limits::TEXTURE_BUFFER_SIZE as u64) as u32
    }

    /// Bytes of the part.
    pub fn bytes(&self) -> u64 {
        let room = (self.buffer.data.read().len() as u64).saturating_sub(self.offset);
        self.size.unwrap_or(room).min(room)
    }
}

pub struct Texture {
    /// The target of the first bind.
    target: AtomicU32,
    pub content: Mutex<Content>,
}

/// How textures of a target are built.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shape {
    pub kind: Kind,
    pub external: bool,
    pub multisample: bool,
}

impl Default for Texture {
    fn default() -> Self {
        Self::new(0)
    }
}

impl Texture {
    pub fn new(target: u32) -> Self {
        let mut sampling = Sampling::default();
        if matches!(target, gl::TEXTURE_EXTERNAL_OES) {
            sampling.state.wrap = [Wrap::Clamp; 3];
            (sampling.state.minify, sampling.state.levels) = (Filter::Linear, None);
        }
        let content = Content {
            levels: Default::default(),
            store: None,
            immutable: 0,
            sampling,
            base_level: 0,
            max_level: 1000,
            swizzle: Channel::PLAIN,
            read_stencil: false,
            automatic_levels: false,
            image_format: gl::IMAGE_FORMAT_COMPATIBILITY_BY_SIZE,
            fixed_places: true,
            crop: [0; 4],
            buffer: None,
            revision: 0,
            stored: false,
            samples: None,
        };
        Self { target: AtomicU32::new(target), content: Mutex::new(content) }
    }

    pub fn target(&self) -> u32 {
        self.target.load(Ordering::Relaxed)
    }

    pub fn shape(&self) -> Shape {
        shape_of(self.target())
    }
}

pub fn shape_of(target: u32) -> Shape {
    let kind = match target {
        gl::TEXTURE_CUBE_MAP => Kind::Cube,
        gl::TEXTURE_CUBE_MAP_ARRAY => Kind::CubeArray,
        gl::TEXTURE_3D => Kind::D3,
        gl::TEXTURE_2D_ARRAY | gl::TEXTURE_2D_MULTISAMPLE_ARRAY => Kind::D2Array,
        _ => Kind::D2,
    };
    Shape {
        kind,
        external: target == gl::TEXTURE_EXTERNAL_OES,
        multisample: matches!(target, gl::TEXTURE_2D_MULTISAMPLE | gl::TEXTURE_2D_MULTISAMPLE_ARRAY),
    }
}

/// The places of a unit, one for each target.
pub const TARGETS: [u32; 9] = [
    gl::TEXTURE_2D,
    gl::TEXTURE_CUBE_MAP,
    gl::TEXTURE_3D,
    gl::TEXTURE_2D_ARRAY,
    gl::TEXTURE_EXTERNAL_OES,
    gl::TEXTURE_2D_MULTISAMPLE,
    gl::TEXTURE_2D_MULTISAMPLE_ARRAY,
    gl::TEXTURE_BUFFER,
    gl::TEXTURE_CUBE_MAP_ARRAY,
];

pub struct Units {
    pub active: usize,
    /// Textures without a number, one for each target.
    pub zero: [Arc<Texture>; TARGETS.len()],
    pub units: Vec<[Bound<Texture>; TARGETS.len()]>,
    pub samplers: Vec<Bound<SamplerObject>>,
    pub images: Vec<ImageUnit>,
}

/// A picture for `imageLoad`.
#[derive(Clone)]
pub struct ImageUnit {
    pub texture: Bound<Texture>,
    pub level: u32,
    pub layered: bool,
    pub layer: u32,
    pub access: u32,
    pub format: u32,
}

impl Default for ImageUnit {
    fn default() -> Self {
        Self {
            texture: Bound::default(),
            level: 0,
            layered: false,
            layer: 0,
            access: gl::READ_ONLY,
            format: gl::R32UI,
        }
    }
}

impl Default for Units {
    fn default() -> Self {
        Self {
            active: 0,
            zero: TARGETS.map(|t| Arc::new(Texture::new(t))),
            units: vec![Default::default(); limits::COMBINED_TEXTURE_UNITS],
            samplers: vec![Bound::default(); limits::COMBINED_TEXTURE_UNITS],
            images: vec![ImageUnit::default(); limits::IMAGE_UNITS],
        }
    }
}

impl Units {
    /// The texture that a unit has for a target. There is always one.
    pub fn texture(&self, unit: usize, target: usize) -> &Arc<Texture> {
        self.units[unit][target].object.as_ref().unwrap_or(&self.zero[target])
    }
}

impl Content {
    /// The levels that a texture can have at most, from the size of the first one.
    pub fn full_chain(size: [u32; 3], kind: Kind) -> u32 {
        let largest = size[0].max(size[1]).max(if kind == Kind::D3 { size[2] } else { 1 });
        32 - largest.leading_zeros()
    }

    pub fn level(&self, face: usize, level: u32) -> Option<&Level> {
        self.levels[face].get(level as usize)?.as_ref()
    }

    /// The first level that counts, and the last one that may.
    fn window(&self) -> (u32, u32) {
        if self.immutable > 0 {
            let base = self.base_level.min(self.immutable - 1);
            return (base, self.max_level.clamp(base, self.immutable - 1));
        }
        (self.base_level, self.max_level)
    }

    /// The first level and the number of levels that a sampler reads. None when the texture is not complete.
    /// Levels behind them that do not fit are left out when the sampler does not use them.
    pub fn complete(&self, kind: Kind, state: &device::SamplerState) -> Option<(u32, u32)> {
        let faces = if kind == Kind::Cube { 6 } else { 1 };
        let (base, last) = self.window();
        let first = self.level(0, base)?;
        if first.size.contains(&0) || last < base {
            return None;
        }
        for face in 0..faces {
            let own = self.level(face, base)?;
            let square = kind != Kind::Cube || own.size[0] == own.size[1];
            if own.internal != first.internal || own.size != first.size || !square {
                return None;
            }
        }
        // Whole numbers, and depth without a comparison, cannot be mixed.
        let mixes = state.minify == Filter::Linear
            || state.magnify == Filter::Linear
            || state.levels == Some(Filter::Linear);
        let whole = matches!(first.internal.format.class(), Class::Int | Class::Uint);
        let depth = first.internal.format.class() == Class::Depth && state.compare.is_none();
        let nearest = state.magnify == Filter::Nearest && state.minify == Filter::Nearest;
        if whole && mixes && !(nearest && state.levels != Some(Filter::Linear)) {
            return None;
        }
        // The formats of version 2.0 for depth are read as they are.
        if depth && !nearest && first.internal.name != gl::DEPTH_COMPONENT16 {
            return None;
        }
        let chain = Self::full_chain(first.size, kind);
        let count = chain.min(last - base + 1);
        for i in 1..count {
            let half = |v: u32| (v >> i).max(1);
            let depth = if kind == Kind::D3 { half(first.size[2]) } else { first.size[2] };
            let wanted = [half(first.size[0]), half(first.size[1]), depth];
            let fits = |l: &Level| l.size == wanted && l.internal == first.internal;
            if !(0..faces).all(|face| self.level(face, base + i).is_some_and(fits)) {
                return state.levels.is_none().then_some((base, i));
            }
        }
        Some((base, count))
    }
}

impl Context {
    /// The place of a target in a unit.
    pub(crate) fn target_index(&self, target: u32) -> Gl<usize> {
        let since = match target {
            gl::TEXTURE_2D | gl::TEXTURE_EXTERNAL_OES => 11,
            gl::TEXTURE_CUBE_MAP => 11,
            gl::TEXTURE_3D | gl::TEXTURE_2D_ARRAY => 30,
            gl::TEXTURE_2D_MULTISAMPLE | gl::TEXTURE_2D_MULTISAMPLE_ARRAY => 31,
            _ => 31,
        };
        let place = TARGETS.iter().position(|t| *t == target).filter(|_| self.version >= since);
        place.ok_or(Stop::Error(gl::INVALID_ENUM))
    }

    pub(crate) fn active_texture(&mut self, unit: u32) -> Gl<()> {
        let at = unit.wrapping_sub(gl::TEXTURE0) as usize;
        if at >= limits::COMBINED_TEXTURE_UNITS {
            return fail(gl::INVALID_ENUM);
        }
        self.textures.active = at;
        Ok(())
    }

    pub(crate) fn bind_texture(&mut self, target: u32, name: u32) -> Gl<()> {
        let place = self.target_index(target)?;
        let mut bound = Bound::default();
        if name != 0 {
            let object = self.shared.textures.lock().get_or_make(name, || Texture::new(target));
            if object.target() != target {
                return fail(gl::INVALID_OPERATION);
            }
            bound = Bound { name, object: Some(object) };
        }
        let active = self.textures.active;
        self.textures.units[active][place] = bound;
        Ok(())
    }

    /// The texture of the active unit for a target.
    pub(crate) fn texture_at(&self, target: u32) -> Gl<Arc<Texture>> {
        let place = self.target_index(target)?;
        Ok(self.textures.texture(self.textures.active, place).clone())
    }

    pub fn delete_textures(&mut self, names: &[u32]) {
        for name in names {
            let Some(object) = self.shared.textures.lock().remove(*name) else { continue };
            self.textures.units.iter_mut().flatten().for_each(|b| b.drop_name(*name));
            for image in &mut self.textures.images {
                if image.texture.name == *name {
                    *image = ImageUnit::default();
                }
            }
            self.framebuffers.drop_texture(&object);
        }
    }

    pub(crate) fn texture_parameter(&mut self, target: u32, what: u32, values: &[Setting]) -> Gl<()> {
        let texture = self.texture_at(target)?;
        let shape = texture.shape();
        let mut own = texture.content.lock();
        let version = self.version;
        let Some(v) = values.first().copied() else { return fail(gl::INVALID_VALUE) };
        let samples = matches!(what, gl::TEXTURE_BASE_LEVEL | gl::TEXTURE_MAX_LEVEL)
            || (gl::TEXTURE_SWIZZLE_R..=gl::TEXTURE_SWIZZLE_A).contains(&what)
            || what == gl::DEPTH_STENCIL_TEXTURE_MODE;
        if shape.multisample && !samples {
            return fail(gl::INVALID_ENUM);
        }
        if shape.external {
            // Pictures from outside have one level and end at their edge.
            let wrap = matches!(what, gl::TEXTURE_WRAP_S | gl::TEXTURE_WRAP_T | gl::TEXTURE_WRAP_R);
            let bad_wrap = wrap && v.word() != gl::CLAMP_TO_EDGE;
            let bad_filter = what == gl::TEXTURE_MIN_FILTER && !matches!(v.word(), gl::NEAREST | gl::LINEAR);
            if bad_wrap || bad_filter {
                return fail(gl::INVALID_ENUM);
            }
        }
        match what {
            gl::TEXTURE_BASE_LEVEL if version >= 30 => {
                if v.int() < 0 {
                    return fail(gl::INVALID_VALUE);
                }
                if shape.multisample && v.int() != 0 {
                    return fail(gl::INVALID_OPERATION);
                }
                own.base_level = v.int() as u32;
            }
            gl::TEXTURE_MAX_LEVEL if version >= 30 => {
                if v.int() < 0 {
                    return fail(gl::INVALID_VALUE);
                }
                own.max_level = v.int() as u32;
            }
            gl::TEXTURE_SWIZZLE_R..=gl::TEXTURE_SWIZZLE_A if version >= 30 => {
                let channel = match v.word() {
                    gl::RED => Channel::R,
                    gl::GREEN => Channel::G,
                    gl::BLUE => Channel::B,
                    gl::ALPHA => Channel::A,
                    gl::ZERO => Channel::Zero,
                    gl::ONE => Channel::One,
                    _ => return fail(gl::INVALID_ENUM),
                };
                own.swizzle[(what - gl::TEXTURE_SWIZZLE_R) as usize] = channel;
            }
            gl::DEPTH_STENCIL_TEXTURE_MODE if version >= 31 => {
                own.read_stencil = match v.word() {
                    gl::DEPTH_COMPONENT => false,
                    gl::STENCIL_INDEX => true,
                    _ => return fail(gl::INVALID_ENUM),
                }
            }
            gl::TEXTURE_BORDER_COLOR if version >= 31 => {
                let Some(four) = values.first_chunk::<4>() else { return fail(gl::INVALID_ENUM) };
                own.sampling.state.border = four.map(super::sampler::border_bits);
            }
            gl::GENERATE_MIPMAP if version < 20 => own.automatic_levels = v.int() != 0,
            gl::TEXTURE_CROP_RECT_OES if version < 20 => {
                let Some(four) = values.first_chunk::<4>() else { return fail(gl::INVALID_ENUM) };
                own.crop = four.map(Setting::int);
            }
            _ if own.sampling.set(what, v, version)? => {}
            _ => return fail(gl::INVALID_ENUM),
        }
        Ok(())
    }

    pub(crate) fn get_texture_parameter(&mut self, target: u32, what: u32) -> Gl<Vec<Setting>> {
        let texture = self.texture_at(target)?;
        let own = texture.content.lock();
        let version = self.version;
        let word = |v: u32| Ok(vec![Setting::Int(v as i32)]);
        match what {
            gl::TEXTURE_BASE_LEVEL if version >= 30 => word(own.base_level),
            gl::TEXTURE_MAX_LEVEL if version >= 30 => word(own.max_level),
            gl::TEXTURE_IMMUTABLE_FORMAT if version >= 20 => word((own.immutable > 0).into()),
            gl::TEXTURE_IMMUTABLE_LEVELS if version >= 30 => word(own.immutable),
            gl::IMAGE_FORMAT_COMPATIBILITY_TYPE if version >= 31 => word(own.image_format),
            gl::DEPTH_STENCIL_TEXTURE_MODE if version >= 31 => {
                word(if own.read_stencil { gl::STENCIL_INDEX } else { gl::DEPTH_COMPONENT })
            }
            gl::TEXTURE_SWIZZLE_R..=gl::TEXTURE_SWIZZLE_A if version >= 30 => {
                word(match own.swizzle[(what - gl::TEXTURE_SWIZZLE_R) as usize] {
                    Channel::R => gl::RED,
                    Channel::G => gl::GREEN,
                    Channel::B => gl::BLUE,
                    Channel::A => gl::ALPHA,
                    Channel::Zero => gl::ZERO,
                    Channel::One => gl::ONE,
                })
            }
            gl::TEXTURE_BORDER_COLOR if version >= 31 => {
                Ok(own.sampling.state.border.map(Setting::Bits).to_vec())
            }
            gl::GENERATE_MIPMAP if version < 20 => word(own.automatic_levels.into()),
            gl::TEXTURE_CROP_RECT_OES if version < 20 => Ok(own.crop.map(Setting::Int).to_vec()),
            gl::REQUIRED_TEXTURE_IMAGE_UNITS_OES => word(1),
            _ => own.sampling.get(what, version).map_or(fail(gl::INVALID_ENUM), |v| Ok(vec![v])),
        }
    }

    pub(crate) fn texture_level_parameter(&mut self, target: u32, level: i32, what: u32) -> Gl<i32> {
        let level = super::positive(level)?;
        let (texture, face) = self.texture_and_face(target)?;
        let many = texture.shape().multisample;
        let own = texture.content.lock();
        let buffer = own.buffer.as_ref().map(|b| Level {
            internal: b.internal,
            size: [b.texels(), 1, 1],
            samples: 1,
            data: None,
        });
        let found = own.level(face, level).or(buffer.as_ref());
        let bits = |i: usize| found.map_or(0, |l| i32::from(l.internal.bits[i]));
        let class = found.map(|l| l.internal.format.class());
        let kind = |i: usize| match class {
            _ if bits(i) == 0 => gl::NONE as i32,
            Some(Class::Int) => gl::INT as i32,
            Some(Class::Uint) => gl::UNSIGNED_INT as i32,
            Some(_) if found.is_some_and(|l| l.internal.is_float()) => gl::FLOAT as i32,
            Some(_) => gl::UNSIGNED_NORMALIZED as i32,
            None => gl::NONE as i32,
        };
        Ok(match what {
            gl::TEXTURE_WIDTH => found.map_or(0, |l| l.size[0] as i32),
            gl::TEXTURE_HEIGHT => found.map_or(0, |l| l.size[1] as i32),
            gl::TEXTURE_DEPTH => found.map_or(0, |l| l.size[2] as i32),
            gl::TEXTURE_SAMPLES => found.filter(|_| many).map_or(0, |l| l.samples as i32),
            gl::TEXTURE_FIXED_SAMPLE_LOCATIONS => own.fixed_places.into(),
            gl::TEXTURE_INTERNAL_FORMAT => found.map_or(gl::RGBA as i32, |l| l.internal.name as i32),
            gl::TEXTURE_RED_SIZE => bits(0),
            gl::TEXTURE_GREEN_SIZE => bits(1),
            gl::TEXTURE_BLUE_SIZE => bits(2),
            gl::TEXTURE_ALPHA_SIZE => bits(3),
            gl::TEXTURE_DEPTH_SIZE => bits(4),
            gl::TEXTURE_STENCIL_SIZE => bits(5),
            gl::TEXTURE_SHARED_SIZE => found.map_or(0, |l| 5 * i32::from(l.internal.name == gl::RGB9_E5)),
            gl::TEXTURE_RED_TYPE => kind(0),
            gl::TEXTURE_GREEN_TYPE => kind(1),
            gl::TEXTURE_BLUE_TYPE => kind(2),
            gl::TEXTURE_ALPHA_TYPE => kind(3),
            gl::TEXTURE_DEPTH_TYPE => kind(4),
            gl::TEXTURE_COMPRESSED => found.map_or(0, |l| l.internal.format.compressed().is_some().into()),
            gl::TEXTURE_BUFFER_DATA_STORE_BINDING => own.buffer.as_ref().map_or(0, |b| b.name as i32),
            gl::TEXTURE_BUFFER_OFFSET => own.buffer.as_ref().map_or(0, |b| b.offset as i32),
            gl::TEXTURE_BUFFER_SIZE => own.buffer.as_ref().map_or(0, |b| b.bytes() as i32),
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    /// `glTexBuffer`: the texels are the bytes of a buffer.
    pub(crate) fn texture_buffer(&mut self, format: u32, name: u32, part: Option<(i64, i64)>) -> Gl<()> {
        let texture = self.texture_at(gl::TEXTURE_BUFFER)?;
        let internal = crate::pixels::format::find(format).ok_or(Stop::Error(gl::INVALID_ENUM))?;
        if name == 0 {
            texture.content.lock().buffer = None;
            return Ok(());
        }
        let Some(buffer) = self.shared.buffers.lock().get(name) else { return fail(gl::INVALID_OPERATION) };
        let (offset, size) = match part {
            None => (0, None),
            Some((offset, size)) => {
                let len = buffer.data.read().len() as i64;
                if offset < 0 || size <= 0 || offset.saturating_add(size) > len || offset % 256 != 0 {
                    return fail(gl::INVALID_VALUE);
                }
                (offset as u64, Some(size as u64))
            }
        };
        let mut own = texture.content.lock();
        own.buffer = Some(BufferPart { name, buffer, internal, offset, size, version: u64::MAX });
        own.store = None;
        own.revision += 1;
        Ok(())
    }
}
