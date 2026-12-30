//! How textures are read: settings of sampler objects, and of textures.

use parking_lot::Mutex;

use super::convert::{compare, compare_name};
use super::{Context, fail};
use crate::api::Gl;
use crate::device::{Filter, SamplerState, Wrap};
use crate::gl;

#[derive(Default)]
pub struct SamplerObject(pub Mutex<Sampling>);

/// The settings that sampler objects and textures share.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Sampling {
    pub state: SamplerState,
    /// Kept while the comparison is off.
    pub compare: crate::device::Compare,
    pub decode_srgb: bool,
    pub anisotropy: f32,
}

impl Default for Sampling {
    fn default() -> Self {
        Self {
            state: SamplerState::default(),
            compare: crate::device::Compare::LessEqual,
            decode_srgb: true,
            anisotropy: 1.0,
        }
    }
}

/// A value of a setting. The program gives it as one type, and the setting may have another one.
#[derive(Clone, Copy, Debug)]
pub enum Setting {
    Int(i32),
    Float(f32),
    /// The color of a border in the type that the app gave it.
    Bits(u32),
}

impl Setting {
    pub fn word(self) -> u32 {
        match self {
            Self::Int(v) => v as u32,
            Self::Float(v) => v as i32 as u32,
            Self::Bits(v) => v,
        }
    }

    pub fn int(self) -> i32 {
        match self {
            Self::Int(v) => v,
            Self::Float(v) => v.round() as i32,
            // Whole numbers stand for colors from -1 to 1.
            Self::Bits(v) => (f64::from(f32::from_bits(v)) * f64::from(i32::MAX)).round() as i32,
        }
    }

    pub fn float(self) -> f32 {
        match self {
            Self::Int(v) => v as f32,
            Self::Float(v) => v,
            Self::Bits(v) => f32::from_bits(v),
        }
    }
}

/// The largest ratio for slanted surfaces.
pub const ANISOTROPY: f32 = 16.0;

fn minifies(v: u32) -> Gl<(Filter, Option<Filter>)> {
    Ok(match v {
        gl::NEAREST => (Filter::Nearest, None),
        gl::LINEAR => (Filter::Linear, None),
        gl::NEAREST_MIPMAP_NEAREST => (Filter::Nearest, Some(Filter::Nearest)),
        gl::LINEAR_MIPMAP_NEAREST => (Filter::Linear, Some(Filter::Nearest)),
        gl::NEAREST_MIPMAP_LINEAR => (Filter::Nearest, Some(Filter::Linear)),
        gl::LINEAR_MIPMAP_LINEAR => (Filter::Linear, Some(Filter::Linear)),
        _ => return fail(gl::INVALID_ENUM),
    })
}

fn wraps(v: u32) -> Gl<Wrap> {
    Ok(match v {
        gl::REPEAT => Wrap::Repeat,
        gl::CLAMP_TO_EDGE => Wrap::Clamp,
        gl::MIRRORED_REPEAT => Wrap::Mirror,
        gl::CLAMP_TO_BORDER => Wrap::Border,
        gl::MIRROR_CLAMP_TO_EDGE_EXT => Wrap::MirrorOnce,
        _ => return fail(gl::INVALID_ENUM),
    })
}

impl Sampling {
    /// Changes a setting. False when it is none of these.
    pub fn set(&mut self, what: u32, v: Setting, version: u32) -> Gl<bool> {
        let s = &mut self.state;
        match what {
            gl::TEXTURE_MIN_FILTER => (s.minify, s.levels) = minifies(v.word())?,
            gl::TEXTURE_MAG_FILTER => {
                s.magnify = match v.word() {
                    gl::NEAREST => Filter::Nearest,
                    gl::LINEAR => Filter::Linear,
                    _ => return fail(gl::INVALID_ENUM),
                }
            }
            gl::TEXTURE_WRAP_S => s.wrap[0] = wraps(v.word())?,
            gl::TEXTURE_WRAP_T => s.wrap[1] = wraps(v.word())?,
            gl::TEXTURE_WRAP_R if version >= 30 => s.wrap[2] = wraps(v.word())?,
            gl::TEXTURE_MIN_LOD if version >= 30 => s.lod[0] = v.float().to_bits(),
            gl::TEXTURE_MAX_LOD if version >= 30 => s.lod[1] = v.float().to_bits(),
            gl::TEXTURE_COMPARE_MODE if version >= 20 => {
                s.compare = match v.word() {
                    gl::NONE => None,
                    gl::COMPARE_REF_TO_TEXTURE => Some(self.compare),
                    _ => return fail(gl::INVALID_ENUM),
                }
            }
            gl::TEXTURE_COMPARE_FUNC if version >= 20 => {
                self.compare = compare(v.word())?;
                s.compare = s.compare.map(|_| self.compare);
            }
            gl::TEXTURE_MAX_ANISOTROPY_EXT => {
                if v.float().is_nan() || v.float() < 1.0 {
                    return fail(gl::INVALID_VALUE);
                }
                self.anisotropy = v.float();
                s.anisotropy = v.float().min(ANISOTROPY) as u8;
            }
            gl::TEXTURE_SRGB_DECODE_EXT => {
                self.decode_srgb = match v.word() {
                    gl::DECODE_EXT => true,
                    gl::SKIP_DECODE_EXT => false,
                    _ => return fail(gl::INVALID_ENUM),
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn get(&self, what: u32, version: u32) -> Option<Setting> {
        let s = &self.state;
        let word = |v: u32| Some(Setting::Int(v as i32));
        let wrap = |w: Wrap| {
            word(match w {
                Wrap::Repeat => gl::REPEAT,
                Wrap::Clamp => gl::CLAMP_TO_EDGE,
                Wrap::Mirror => gl::MIRRORED_REPEAT,
                Wrap::Border => gl::CLAMP_TO_BORDER,
                Wrap::MirrorOnce => gl::MIRROR_CLAMP_TO_EDGE_EXT,
            })
        };
        match what {
            gl::TEXTURE_MIN_FILTER => word(match (s.minify, s.levels) {
                (Filter::Nearest, None) => gl::NEAREST,
                (Filter::Linear, None) => gl::LINEAR,
                (Filter::Nearest, Some(Filter::Nearest)) => gl::NEAREST_MIPMAP_NEAREST,
                (Filter::Linear, Some(Filter::Nearest)) => gl::LINEAR_MIPMAP_NEAREST,
                (Filter::Nearest, Some(Filter::Linear)) => gl::NEAREST_MIPMAP_LINEAR,
                (Filter::Linear, Some(Filter::Linear)) => gl::LINEAR_MIPMAP_LINEAR,
            }),
            gl::TEXTURE_MAG_FILTER => {
                word(if s.magnify == Filter::Nearest { gl::NEAREST } else { gl::LINEAR })
            }
            gl::TEXTURE_WRAP_S => wrap(s.wrap[0]),
            gl::TEXTURE_WRAP_T => wrap(s.wrap[1]),
            gl::TEXTURE_WRAP_R if version >= 30 => wrap(s.wrap[2]),
            gl::TEXTURE_MIN_LOD if version >= 30 => Some(Setting::Float(f32::from_bits(s.lod[0]))),
            gl::TEXTURE_MAX_LOD if version >= 30 => Some(Setting::Float(f32::from_bits(s.lod[1]))),
            gl::TEXTURE_COMPARE_MODE if version >= 20 => {
                word(if s.compare.is_some() { gl::COMPARE_REF_TO_TEXTURE } else { gl::NONE })
            }
            gl::TEXTURE_COMPARE_FUNC if version >= 20 => word(compare_name(self.compare)),
            gl::TEXTURE_MAX_ANISOTROPY_EXT => Some(Setting::Float(self.anisotropy)),
            gl::TEXTURE_SRGB_DECODE_EXT => {
                word(if self.decode_srgb { gl::DECODE_EXT } else { gl::SKIP_DECODE_EXT })
            }
            _ => None,
        }
    }
}

impl Context {
    pub(crate) fn bind_sampler(&mut self, unit: u32, name: u32) -> Gl<()> {
        if unit as usize >= crate::limits::COMBINED_TEXTURE_UNITS {
            return fail(gl::INVALID_VALUE);
        }
        let mut samplers = self.shared.samplers.lock();
        if name != 0 && !samplers.is_taken(name) {
            return fail(gl::INVALID_OPERATION);
        }
        let object = (name != 0).then(|| samplers.get_or_make(name, SamplerObject::default));
        self.textures.samplers[unit as usize] = super::buffer::Bound { name, object };
        Ok(())
    }

    pub(crate) fn delete_samplers(&mut self, names: &[u32]) {
        for name in names {
            self.shared.samplers.lock().remove(*name);
            self.textures.samplers.iter_mut().for_each(|s| s.drop_name(*name));
        }
    }

    fn sampler(&self, name: u32) -> Gl<std::sync::Arc<SamplerObject>> {
        let mut samplers = self.shared.samplers.lock();
        if name == 0 || !samplers.is_taken(name) {
            return fail(gl::INVALID_OPERATION);
        }
        Ok(samplers.get_or_make(name, SamplerObject::default))
    }

    pub(crate) fn sampler_parameter(&mut self, name: u32, what: u32, values: &[Setting]) -> Gl<()> {
        let sampler = self.sampler(name)?;
        let mut own = sampler.0.lock();
        if what == gl::TEXTURE_BORDER_COLOR && self.version >= 31 {
            let Some(four) = values.first_chunk::<4>() else { return fail(gl::INVALID_ENUM) };
            own.state.border = four.map(border_bits);
            return Ok(());
        }
        let Some(v) = values.first() else { return fail(gl::INVALID_VALUE) };
        if own.set(what, *v, self.version)? { Ok(()) } else { fail(gl::INVALID_ENUM) }
    }

    pub(crate) fn get_sampler_parameter(&mut self, name: u32, what: u32) -> Gl<Vec<Setting>> {
        let sampler = self.sampler(name)?;
        let own = sampler.0.lock();
        if what == gl::TEXTURE_BORDER_COLOR && self.version >= 31 {
            return Ok(own.state.border.map(Setting::Bits).to_vec());
        }
        own.get(what, self.version).map_or(fail(gl::INVALID_ENUM), |v| Ok(vec![v]))
    }
}

/// The color of a border is kept with the type that it was given.
pub fn border_bits(v: Setting) -> u32 {
    match v {
        Setting::Int(v) => (v as f32 / i32::MAX as f32).max(-1.0).to_bits(),
        Setting::Float(v) => v.to_bits(),
        Setting::Bits(v) => v,
    }
}
