//! `glGetIntegerv` and its relatives.

use super::buffer::{Bound, indexed};
use super::convert::{compare_name, factor_name, stencil_name};
use super::texture::TARGETS;
use super::{Context, debug, fail};
use crate::api::{Gl, Stop};
use crate::device::Culled;
use crate::device::driver::MOST_POINT;
use crate::gl;
use crate::limits;
use crate::pixels::format;

const LOSE_CONTEXT_ON_RESET: u32 = 0x8252;
const CONTEXT_ROBUST_ACCESS: u32 = 0x90f3;

/// Values of a setting, with the type that they have here.
#[derive(Clone, Debug, PartialEq)]
pub enum Values {
    Int(Vec<i64>),
    Bool(Vec<bool>),
    Float(Vec<f32>),
    /// Numbers up to 1 that become the largest whole number.
    Unit(Vec<f32>),
}

impl Values {
    pub fn ints(&self) -> Vec<i64> {
        match self {
            Self::Int(v) => v.clone(),
            Self::Bool(v) => v.iter().map(|b| (*b).into()).collect(),
            Self::Float(v) => v.iter().map(|f| f64::from(*f).round() as i64).collect(),
            Self::Unit(v) => {
                let scale = f64::from(i32::MAX);
                v.iter().map(|f| (f64::from(f.clamp(-1.0, 1.0)) * scale).round() as i64).collect()
            }
        }
    }

    pub fn floats(&self) -> Vec<f32> {
        match self {
            Self::Int(v) => v.iter().map(|i| *i as f32).collect(),
            Self::Bool(v) => v.iter().map(|b| f32::from(u8::from(*b))).collect(),
            Self::Float(v) | Self::Unit(v) => v.clone(),
        }
    }

    pub fn bools(&self) -> Vec<u8> {
        match self {
            Self::Int(v) => v.iter().map(|i| (*i != 0).into()).collect(),
            Self::Bool(v) => v.iter().map(|b| (*b).into()).collect(),
            Self::Float(v) | Self::Unit(v) => v.iter().map(|f| (*f != 0.0).into()).collect(),
        }
    }
}

fn one(v: impl Into<i64>) -> Gl<Values> {
    Ok(Values::Int(vec![v.into()]))
}

fn size(v: usize) -> Gl<Values> {
    Ok(Values::Int(vec![v as i64]))
}

fn name<T>(b: &Bound<T>) -> Gl<Values> {
    one(b.name)
}

impl Context {
    pub(crate) fn get(&mut self, what: u32) -> Gl<Values> {
        if self.version < 20
            && let Some(values) = self.fixed_get(what)
        {
            return Ok(values);
        }
        if let Some(values) = self.common(what)? {
            return Ok(values);
        }
        if self.version >= 20
            && let Some(values) = self.for_shaders(what)?
        {
            return Ok(values);
        }
        if self.version >= 30
            && let Some(values) = self.since_30(what)?
        {
            return Ok(values);
        }
        if self.version >= 31
            && let Some(values) = self.since_31(what)?
        {
            return Ok(values);
        }
        fail(gl::INVALID_ENUM)
    }

    /// Settings of all versions.
    fn common(&mut self, what: u32) -> Gl<Option<Values>> {
        if let Some(place) = binding_place(what).filter(|p| self.target_index(TARGETS[*p]).is_ok()) {
            let bound = &self.textures.units[self.textures.active][place];
            return name(bound).map(Some);
        }
        let bits = |c: &mut Self, i: usize| -> Gl<Values> {
            let Some(object) = c.framebuffers.draw.object.clone() else {
                let bits = c.framebuffers.surfaces.0.as_ref().map_or([0; 6], |s| s.bits());
                return one(bits[i]);
            };
            drop(object);
            let places = [
                gl::COLOR_ATTACHMENT0,
                gl::COLOR_ATTACHMENT0,
                gl::COLOR_ATTACHMENT0,
                gl::COLOR_ATTACHMENT0,
                gl::DEPTH_ATTACHMENT,
                gl::STENCIL_ATTACHMENT,
            ];
            let part = [
                gl::FRAMEBUFFER_ATTACHMENT_RED_SIZE,
                gl::FRAMEBUFFER_ATTACHMENT_GREEN_SIZE,
                gl::FRAMEBUFFER_ATTACHMENT_BLUE_SIZE,
                gl::FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE,
                gl::FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE,
                gl::FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE,
            ];
            one(c.attachment_parameter(gl::FRAMEBUFFER, places[i], part[i]).unwrap_or(0))
        };
        match what {
            gl::RED_BITS => return bits(self, 0).map(Some),
            gl::GREEN_BITS => return bits(self, 1).map(Some),
            gl::BLUE_BITS => return bits(self, 2).map(Some),
            gl::ALPHA_BITS => return bits(self, 3).map(Some),
            gl::DEPTH_BITS => return bits(self, 4).map(Some),
            gl::STENCIL_BITS => return bits(self, 5).map(Some),
            gl::ELEMENT_ARRAY_BUFFER_BINDING => {
                return one(self.vertices.current().elements.name).map(Some);
            }
            gl::SAMPLES | gl::SAMPLE_BUFFERS => {
                let samples = self.draw_target().map_or(0, |t| if t.samples > 1 { t.samples } else { 0 });
                return one(if what == gl::SAMPLES { samples } else { u32::from(samples > 0) }).map(Some);
            }
            gl::IMPLEMENTATION_COLOR_READ_FORMAT => return one(self.natural_pixels()?.0).map(Some),
            gl::IMPLEMENTATION_COLOR_READ_TYPE => return one(self.natural_pixels()?.1).map(Some),
            _ => {}
        }
        let s = &self.state;
        let (front, back) = (&s.stencil[0], &s.stencil[1]);
        let blend = &s.blend[0];
        let mask = s.raster.color_mask[0];
        let rect =
            |r: &crate::device::Rect| Ok(Values::Int([r.x, r.y, r.width, r.height].map(i64::from).to_vec()));
        let floats = |v: &[f32]| Ok(Values::Float(v.to_vec()));
        let flag = |v: bool| Ok(Values::Bool(vec![v]));
        Ok(Some(match what {
            gl::ACTIVE_TEXTURE => one(gl::TEXTURE0 + self.textures.active as u32),
            gl::ALIASED_LINE_WIDTH_RANGE => floats(&[1.0, limits::LINE_WIDTH]),
            gl::ALIASED_POINT_SIZE_RANGE => floats(&[1.0, MOST_POINT]),
            gl::ARRAY_BUFFER_BINDING => name(&self.buffers.array),
            gl::BLEND_COLOR => Ok(Values::Unit(s.blend_color.to_vec())),
            gl::BLEND_DST_RGB | gl::BLEND_DST => one(factor_name(blend.target[0])),
            gl::BLEND_DST_ALPHA => one(factor_name(blend.target[1])),
            gl::BLEND_SRC_RGB | gl::BLEND_SRC => one(factor_name(blend.source[0])),
            gl::BLEND_SRC_ALPHA => one(factor_name(blend.source[1])),
            gl::BLEND_EQUATION_RGB => one(self.blend_equation_name(0, 0)),
            gl::BLEND_EQUATION_ALPHA => one(self.blend_equation_name(0, 1)),
            gl::COLOR_CLEAR_VALUE => Ok(Values::Unit(s.clear_color.to_vec())),
            gl::COLOR_WRITEMASK => Ok(Values::Bool((0..4).map(|i| mask >> i & 1 != 0).collect())),
            gl::COMPRESSED_TEXTURE_FORMATS => {
                Ok(Values::Int(format::compressed_formats().into_iter().map(i64::from).collect()))
            }
            gl::NUM_COMPRESSED_TEXTURE_FORMATS => size(format::compressed_formats().len()),
            gl::CULL_FACE_MODE => one(match s.cull_mode {
                Culled::Front => gl::FRONT,
                Culled::Back => gl::BACK,
                Culled::Both => gl::FRONT_AND_BACK,
            }),
            gl::DEPTH_CLEAR_VALUE => Ok(Values::Unit(vec![s.clear_depth])),
            gl::DEPTH_FUNC => one(compare_name(s.depth_function)),
            gl::DEPTH_RANGE => Ok(Values::Unit(vec![s.depth_range.0, s.depth_range.1])),
            gl::DEPTH_WRITEMASK => flag(s.raster.depth_write),
            gl::FRONT_FACE => one(if s.raster.clockwise { gl::CW } else { gl::CCW }),
            gl::GENERATE_MIPMAP_HINT => one(s.mipmap_hint),
            gl::LINE_WIDTH => floats(&[s.line_width]),
            gl::MAX_TEXTURE_SIZE | gl::MAX_CUBE_MAP_TEXTURE_SIZE => size(limits::TEXTURE_SIZE),
            gl::MAX_VIEWPORT_DIMS => Ok(Values::Int(vec![limits::TEXTURE_SIZE as i64; 2])),
            gl::MAX_TEXTURE_MAX_ANISOTROPY_EXT => floats(&[super::sampler::ANISOTROPY]),
            gl::MAX_RENDERBUFFER_SIZE => size(limits::TEXTURE_SIZE),
            gl::PACK_ALIGNMENT => one(s.pack.alignment),
            gl::UNPACK_ALIGNMENT => one(s.unpack.alignment),
            gl::POLYGON_OFFSET_FACTOR => floats(&[s.offset[0]]),
            gl::POLYGON_OFFSET_UNITS => floats(&[s.offset[1]]),
            gl::SAMPLE_COVERAGE_VALUE => floats(&[s.coverage.0]),
            gl::SAMPLE_COVERAGE_INVERT => flag(s.coverage.1),
            gl::SCISSOR_BOX => rect(&s.scissor),
            gl::VIEWPORT => rect(&s.viewport),
            gl::STENCIL_CLEAR_VALUE => one(s.clear_stencil),
            gl::STENCIL_FAIL => one(stencil_name(front.fail)),
            gl::STENCIL_FUNC => one(compare_name(front.compare)),
            gl::STENCIL_PASS_DEPTH_FAIL => one(stencil_name(front.depth_fail)),
            gl::STENCIL_PASS_DEPTH_PASS => one(stencil_name(front.pass)),
            gl::STENCIL_REF => one(s.stencil_reference[0]),
            gl::STENCIL_VALUE_MASK => one(front.read_mask),
            gl::STENCIL_WRITEMASK => one(front.write_mask),
            gl::STENCIL_BACK_FAIL => one(stencil_name(back.fail)),
            gl::STENCIL_BACK_FUNC => one(compare_name(back.compare)),
            gl::STENCIL_BACK_PASS_DEPTH_FAIL => one(stencil_name(back.depth_fail)),
            gl::STENCIL_BACK_PASS_DEPTH_PASS => one(stencil_name(back.pass)),
            gl::STENCIL_BACK_REF => one(s.stencil_reference[1]),
            gl::STENCIL_BACK_VALUE_MASK => one(back.read_mask),
            gl::STENCIL_BACK_WRITEMASK => one(back.write_mask),
            gl::SUBPIXEL_BITS => one(8),
            gl::FRAMEBUFFER_BINDING => name(&self.framebuffers.draw),
            gl::RENDERBUFFER_BINDING => name(&self.framebuffers.renderbuffer),
            _ => match self.is_enabled(what) {
                Ok(on) => flag(on),
                Err(_) => return Ok(None),
            },
        }?))
    }

    fn for_shaders(&mut self, what: u32) -> Gl<Option<Values>> {
        let s = &self.state;
        Ok(Some(match what {
            gl::CURRENT_PROGRAM => name(&self.programs.current),
            gl::FRAGMENT_SHADER_DERIVATIVE_HINT => one(s.derivative_hint),
            gl::MAX_COMBINED_TEXTURE_IMAGE_UNITS => size(limits::COMBINED_TEXTURE_UNITS),
            gl::MAX_TEXTURE_IMAGE_UNITS | gl::MAX_VERTEX_TEXTURE_IMAGE_UNITS => size(limits::TEXTURE_UNITS),
            gl::MAX_FRAGMENT_UNIFORM_VECTORS => size(limits::FRAGMENT_UNIFORM_VECTORS),
            gl::MAX_VERTEX_UNIFORM_VECTORS => size(limits::VERTEX_UNIFORM_VECTORS),
            gl::MAX_VARYING_VECTORS => size(limits::VARYING_VECTORS),
            gl::MAX_VERTEX_ATTRIBS => size(limits::VERTEX_ATTRIBS),
            gl::NUM_SHADER_BINARY_FORMATS | gl::NUM_PROGRAM_BINARY_FORMATS => one(0),
            gl::SHADER_BINARY_FORMATS | gl::PROGRAM_BINARY_FORMATS => Ok(Values::Int(Vec::new())),
            gl::SHADER_COMPILER => Ok(Values::Bool(vec![true])),
            // From extensions of version 2.0.
            gl::MAX_DRAW_BUFFERS | gl::MAX_COLOR_ATTACHMENTS => size(limits::DRAW_BUFFERS),
            gl::MAX_SAMPLES => size(limits::SAMPLES),
            gl::RESET_NOTIFICATION_STRATEGY => {
                one(if self.tells_reset { LOSE_CONTEXT_ON_RESET } else { gl::NO_RESET_NOTIFICATION })
            }
            CONTEXT_ROBUST_ACCESS => Ok(Values::Bool(vec![self.robust])),
            gl::VERTEX_ARRAY_BINDING => one(self.vertices.bound),
            gl::UNPACK_ROW_LENGTH => one(s.unpack.row_length),
            gl::UNPACK_SKIP_PIXELS => one(s.unpack.skip_pixels),
            gl::UNPACK_SKIP_ROWS => one(s.unpack.skip_rows),
            gl::DRAW_BUFFER0..=gl::DRAW_BUFFER15 => {
                let i = (what - gl::DRAW_BUFFER0) as usize;
                if i >= limits::DRAW_BUFFERS {
                    return Ok(None);
                }
                one(match &self.framebuffers.draw.object {
                    Some(object) => object.lock().draw_buffers[i],
                    None if i == 0 => self.framebuffers.default_draw,
                    None => gl::NONE,
                })
            }
            _ => return Ok(None),
        }?))
    }

    fn since_30(&mut self, what: u32) -> Gl<Option<Values>> {
        let (s, b) = (&self.state, &self.buffers);
        let flag = |v: bool| Ok(Values::Bool(vec![v]));
        Ok(Some(match what {
            gl::COPY_READ_BUFFER_BINDING => name(&b.copy_read),
            gl::COPY_WRITE_BUFFER_BINDING => name(&b.copy_write),
            gl::PIXEL_PACK_BUFFER_BINDING => name(&b.pack),
            gl::PIXEL_UNPACK_BUFFER_BINDING => name(&b.unpack),
            gl::UNIFORM_BUFFER_BINDING => name(&b.uniform),
            gl::TRANSFORM_FEEDBACK_BUFFER_BINDING => name(&b.feedback),
            gl::READ_FRAMEBUFFER_BINDING => name(&self.framebuffers.read),
            gl::READ_BUFFER => one(match &self.framebuffers.read.object {
                Some(object) => object.lock().read_buffer,
                None => self.framebuffers.default_read,
            }),
            gl::SAMPLER_BINDING => name(&self.textures.samplers[self.textures.active]),
            gl::TRANSFORM_FEEDBACK_BINDING => one(self.feedback.bound),
            gl::TRANSFORM_FEEDBACK_ACTIVE => flag(self.feedback.is_active()),
            gl::TRANSFORM_FEEDBACK_PAUSED => flag(self.feedback.is_paused()),
            gl::PACK_ROW_LENGTH => one(s.pack.row_length),
            gl::PACK_SKIP_PIXELS => one(s.pack.skip_pixels),
            gl::PACK_SKIP_ROWS => one(s.pack.skip_rows),
            gl::UNPACK_IMAGE_HEIGHT => one(s.unpack.image_height),
            gl::UNPACK_SKIP_IMAGES => one(s.unpack.skip_images),
            gl::MAJOR_VERSION => one(self.version / 10),
            gl::MINOR_VERSION => one(self.version % 10),
            gl::NUM_EXTENSIONS => size(self.extensions().len()),
            gl::CONTEXT_FLAGS => one(0),
            gl::MAX_3D_TEXTURE_SIZE => size(limits::TEXTURE_3D_SIZE),
            gl::MAX_ARRAY_TEXTURE_LAYERS => size(limits::TEXTURE_LAYERS),
            gl::MAX_ELEMENT_INDEX => one(i64::from(u32::MAX - 1)),
            gl::MAX_ELEMENTS_INDICES | gl::MAX_ELEMENTS_VERTICES => one(1 << 20),
            gl::MAX_TEXTURE_LOD_BIAS => Ok(Values::Float(vec![15.0])),
            gl::MIN_PROGRAM_TEXEL_OFFSET => one(limits::TEXEL_OFFSET.0),
            gl::MAX_PROGRAM_TEXEL_OFFSET => one(limits::TEXEL_OFFSET.1),
            gl::MAX_SERVER_WAIT_TIMEOUT => one(0),
            gl::MAX_VARYING_COMPONENTS => size(limits::VARYING_VECTORS * 4),
            gl::MAX_VERTEX_OUTPUT_COMPONENTS => size((limits::VARYING_VECTORS + 1) * 4),
            gl::MAX_FRAGMENT_INPUT_COMPONENTS => size(limits::VARYING_VECTORS * 4),
            gl::MAX_VERTEX_UNIFORM_COMPONENTS => size(limits::VERTEX_UNIFORM_VECTORS * 4),
            gl::MAX_FRAGMENT_UNIFORM_COMPONENTS => size(limits::FRAGMENT_UNIFORM_VECTORS * 4),
            gl::MAX_VERTEX_UNIFORM_BLOCKS | gl::MAX_FRAGMENT_UNIFORM_BLOCKS => size(limits::UNIFORM_BLOCKS),
            gl::MAX_COMBINED_UNIFORM_BLOCKS => size(limits::COMBINED_UNIFORM_BLOCKS),
            gl::MAX_UNIFORM_BUFFER_BINDINGS => size(limits::UNIFORM_BUFFER_BINDINGS),
            gl::MAX_UNIFORM_BLOCK_SIZE => size(limits::UNIFORM_BLOCK_SIZE),
            gl::UNIFORM_BUFFER_OFFSET_ALIGNMENT => size(limits::UNIFORM_BUFFER_ALIGNMENT),
            gl::MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS
            | gl::MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS
            | gl::MAX_COMBINED_COMPUTE_UNIFORM_COMPONENTS
            | gl::MAX_COMBINED_GEOMETRY_UNIFORM_COMPONENTS
            | gl::MAX_COMBINED_TESS_CONTROL_UNIFORM_COMPONENTS
            | gl::MAX_COMBINED_TESS_EVALUATION_UNIFORM_COMPONENTS => size(
                limits::VERTEX_UNIFORM_VECTORS * 4 + limits::UNIFORM_BLOCKS * limits::UNIFORM_BLOCK_SIZE / 4,
            ),
            gl::MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS => size(limits::FEEDBACK_COMPONENTS),
            gl::MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS => size(limits::FEEDBACK_BUFFERS),
            gl::MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS => size(limits::FEEDBACK_SEPARATE_COMPONENTS),
            gl::MAX_DEBUG_MESSAGE_LENGTH => size(debug::MESSAGE),
            gl::MAX_DEBUG_LOGGED_MESSAGES => size(debug::LOG),
            gl::MAX_DEBUG_GROUP_STACK_DEPTH => size(debug::GROUPS),
            gl::MAX_LABEL_LENGTH => size(debug::LABEL),
            gl::DEBUG_LOGGED_MESSAGES => size(self.log_len()),
            gl::DEBUG_NEXT_LOGGED_MESSAGE_LENGTH => size(self.next_message_len()),
            gl::DEBUG_GROUP_STACK_DEPTH => size(self.group_depth()),
            _ => return Ok(None),
        }?))
    }

    fn since_31(&mut self, what: u32) -> Gl<Option<Values>> {
        let b = &self.buffers;
        let units = limits::TEXTURE_UNITS;
        let vectors = limits::VERTEX_UNIFORM_VECTORS * 4;
        Ok(Some(match what {
            gl::ATOMIC_COUNTER_BUFFER_BINDING => name(&b.counter),
            gl::SHADER_STORAGE_BUFFER_BINDING => name(&b.storage),
            gl::DRAW_INDIRECT_BUFFER_BINDING => name(&b.draw),
            gl::DISPATCH_INDIRECT_BUFFER_BINDING => name(&b.dispatch),
            gl::TEXTURE_BUFFER_BINDING => name(&b.texture),
            gl::PROGRAM_PIPELINE_BINDING => name(&self.programs.pipeline),
            gl::MAX_COMPUTE_SHARED_MEMORY_SIZE => size(limits::COMPUTE_SHARED_BYTES),
            gl::MAX_COMPUTE_WORK_GROUP_INVOCATIONS => size(limits::COMPUTE_INVOCATIONS),
            gl::MAX_COMPUTE_UNIFORM_BLOCKS => size(limits::UNIFORM_BLOCKS),
            gl::MAX_COMPUTE_TEXTURE_IMAGE_UNITS => size(units),
            gl::MAX_COMPUTE_UNIFORM_COMPONENTS => size(vectors),
            gl::MAX_COMPUTE_ATOMIC_COUNTER_BUFFERS
            | gl::MAX_FRAGMENT_ATOMIC_COUNTER_BUFFERS
            | gl::MAX_COMBINED_ATOMIC_COUNTER_BUFFERS => size(limits::ATOMIC_BUFFERS),
            gl::MAX_COMPUTE_ATOMIC_COUNTERS
            | gl::MAX_FRAGMENT_ATOMIC_COUNTERS
            | gl::MAX_COMBINED_ATOMIC_COUNTERS => size(limits::ATOMIC_COUNTERS),
            gl::MAX_VERTEX_ATOMIC_COUNTER_BUFFERS
            | gl::MAX_VERTEX_ATOMIC_COUNTERS
            | gl::MAX_VERTEX_IMAGE_UNIFORMS => one(0),
            gl::MAX_ATOMIC_COUNTER_BUFFER_BINDINGS => size(limits::ATOMIC_BUFFER_BINDINGS),
            gl::MAX_ATOMIC_COUNTER_BUFFER_SIZE => size(limits::ATOMIC_BUFFER_SIZE),
            gl::MAX_COMPUTE_IMAGE_UNIFORMS
            | gl::MAX_FRAGMENT_IMAGE_UNIFORMS
            | gl::MAX_COMBINED_IMAGE_UNIFORMS => size(limits::IMAGE_UNIFORMS),
            gl::MAX_IMAGE_UNITS => size(limits::IMAGE_UNITS),
            gl::MAX_COMPUTE_SHADER_STORAGE_BLOCKS
            | gl::MAX_VERTEX_SHADER_STORAGE_BLOCKS
            | gl::MAX_FRAGMENT_SHADER_STORAGE_BLOCKS => size(limits::STORAGE_BLOCKS),
            gl::MAX_COMBINED_SHADER_STORAGE_BLOCKS => size(limits::COMBINED_STORAGE_BLOCKS),
            gl::MAX_SHADER_STORAGE_BUFFER_BINDINGS => size(limits::STORAGE_BUFFER_BINDINGS),
            gl::MAX_SHADER_STORAGE_BLOCK_SIZE => size(limits::STORAGE_BLOCK_SIZE),
            gl::SHADER_STORAGE_BUFFER_OFFSET_ALIGNMENT => size(limits::STORAGE_BUFFER_ALIGNMENT),
            gl::MAX_COMBINED_SHADER_OUTPUT_RESOURCES => {
                size(limits::IMAGE_UNIFORMS + limits::DRAW_BUFFERS + limits::STORAGE_BLOCKS)
            }
            gl::MAX_UNIFORM_LOCATIONS => size(limits::UNIFORM_LOCATIONS),
            gl::MAX_VERTEX_ATTRIB_BINDINGS => size(limits::VERTEX_ATTRIBS),
            gl::MAX_VERTEX_ATTRIB_RELATIVE_OFFSET => one(2047),
            gl::MAX_VERTEX_ATTRIB_STRIDE => size(limits::VERTEX_ATTRIB_STRIDE),
            gl::MAX_COLOR_TEXTURE_SAMPLES
            | gl::MAX_DEPTH_TEXTURE_SAMPLES
            | gl::MAX_INTEGER_SAMPLES
            | gl::MAX_FRAMEBUFFER_SAMPLES => size(limits::SAMPLES),
            gl::MAX_SAMPLE_MASK_WORDS => one(1),
            gl::MAX_FRAMEBUFFER_WIDTH | gl::MAX_FRAMEBUFFER_HEIGHT => size(limits::TEXTURE_SIZE),
            gl::MAX_FRAMEBUFFER_LAYERS => size(limits::TEXTURE_LAYERS),
            gl::MIN_PROGRAM_TEXTURE_GATHER_OFFSET => one(limits::TEXEL_OFFSET.0),
            gl::MAX_PROGRAM_TEXTURE_GATHER_OFFSET => one(limits::TEXEL_OFFSET.1),
            gl::MAX_TEXTURE_BUFFER_SIZE => size(limits::TEXTURE_BUFFER_SIZE),
            gl::TEXTURE_BUFFER_OFFSET_ALIGNMENT => one(256),
            gl::MAX_GEOMETRY_INPUT_COMPONENTS | gl::MAX_GEOMETRY_OUTPUT_COMPONENTS => {
                size(limits::GEOMETRY_COMPONENTS)
            }
            gl::MAX_GEOMETRY_OUTPUT_VERTICES => size(limits::GEOMETRY_VERTICES),
            gl::MAX_GEOMETRY_TOTAL_OUTPUT_COMPONENTS => size(limits::GEOMETRY_TOTAL_COMPONENTS),
            gl::MAX_GEOMETRY_SHADER_INVOCATIONS => size(limits::GEOMETRY_INVOCATIONS),
            gl::MAX_GEOMETRY_UNIFORM_COMPONENTS
            | gl::MAX_TESS_CONTROL_UNIFORM_COMPONENTS
            | gl::MAX_TESS_EVALUATION_UNIFORM_COMPONENTS => size(vectors),
            gl::MAX_GEOMETRY_UNIFORM_BLOCKS
            | gl::MAX_TESS_CONTROL_UNIFORM_BLOCKS
            | gl::MAX_TESS_EVALUATION_UNIFORM_BLOCKS => size(limits::UNIFORM_BLOCKS),
            gl::MAX_GEOMETRY_TEXTURE_IMAGE_UNITS
            | gl::MAX_TESS_CONTROL_TEXTURE_IMAGE_UNITS
            | gl::MAX_TESS_EVALUATION_TEXTURE_IMAGE_UNITS => size(units),
            gl::MAX_GEOMETRY_ATOMIC_COUNTER_BUFFERS
            | gl::MAX_GEOMETRY_ATOMIC_COUNTERS
            | gl::MAX_GEOMETRY_IMAGE_UNIFORMS
            | gl::MAX_GEOMETRY_SHADER_STORAGE_BLOCKS
            | gl::MAX_TESS_CONTROL_ATOMIC_COUNTER_BUFFERS
            | gl::MAX_TESS_CONTROL_ATOMIC_COUNTERS
            | gl::MAX_TESS_CONTROL_IMAGE_UNIFORMS
            | gl::MAX_TESS_CONTROL_SHADER_STORAGE_BLOCKS
            | gl::MAX_TESS_EVALUATION_ATOMIC_COUNTER_BUFFERS
            | gl::MAX_TESS_EVALUATION_ATOMIC_COUNTERS
            | gl::MAX_TESS_EVALUATION_IMAGE_UNIFORMS
            | gl::MAX_TESS_EVALUATION_SHADER_STORAGE_BLOCKS => one(0),
            gl::LAYER_PROVOKING_VERTEX => one(gl::UNDEFINED_VERTEX),
            gl::MAX_PATCH_VERTICES => size(limits::PATCH_VERTICES),
            gl::MAX_TESS_GEN_LEVEL => size(limits::TESS_LEVEL),
            gl::MAX_TESS_CONTROL_INPUT_COMPONENTS
            | gl::MAX_TESS_CONTROL_OUTPUT_COMPONENTS
            | gl::MAX_TESS_EVALUATION_INPUT_COMPONENTS
            | gl::MAX_TESS_EVALUATION_OUTPUT_COMPONENTS => size(limits::GEOMETRY_COMPONENTS),
            gl::MAX_TESS_CONTROL_TOTAL_OUTPUT_COMPONENTS => one(4096),
            gl::MAX_TESS_PATCH_COMPONENTS => one(120),
            gl::PATCH_VERTICES => one(self.state.patch_vertices),
            gl::PRIMITIVE_RESTART_FOR_PATCHES_SUPPORTED => Ok(Values::Bool(vec![false])),
            gl::MIN_SAMPLE_SHADING_VALUE => Ok(Values::Float(vec![self.state.min_sample_shading])),
            gl::MIN_FRAGMENT_INTERPOLATION_OFFSET => Ok(Values::Float(vec![-0.5])),
            gl::MAX_FRAGMENT_INTERPOLATION_OFFSET => Ok(Values::Float(vec![0.5])),
            gl::FRAGMENT_INTERPOLATION_OFFSET_BITS => one(4),
            gl::MULTISAMPLE_LINE_WIDTH_RANGE => Ok(Values::Float(vec![1.0, limits::LINE_WIDTH])),
            gl::MULTISAMPLE_LINE_WIDTH_GRANULARITY => Ok(Values::Float(vec![1.0])),
            gl::PRIMITIVE_BOUNDING_BOX => Ok(Values::Float(self.state.bounding_box.to_vec())),
            _ => return Ok(None),
        }?))
    }

    /// `glGetIntegeri_v` and its relatives.
    pub(crate) fn get_indexed(&mut self, what: u32, index: u32) -> Gl<Values> {
        let i = index as usize;
        let bad = Stop::Error(gl::INVALID_VALUE);
        let part = |list: &[super::buffer::Indexed], count: usize, which: usize| {
            if i >= count {
                return Err(bad);
            }
            let own = indexed(list, i);
            one(match which {
                0 => own.buffer.name.into(),
                1 => own.offset as i64,
                _ => own.size.unwrap_or(0) as i64,
            })
        };
        let b = &self.buffers;
        let v31 = self.version >= 31;
        match what {
            gl::UNIFORM_BUFFER_BINDING => part(&b.uniforms, limits::UNIFORM_BUFFER_BINDINGS, 0),
            gl::UNIFORM_BUFFER_START => part(&b.uniforms, limits::UNIFORM_BUFFER_BINDINGS, 1),
            gl::UNIFORM_BUFFER_SIZE => part(&b.uniforms, limits::UNIFORM_BUFFER_BINDINGS, 2),
            gl::SHADER_STORAGE_BUFFER_BINDING if v31 => part(&b.storages, limits::STORAGE_BUFFER_BINDINGS, 0),
            gl::SHADER_STORAGE_BUFFER_START if v31 => part(&b.storages, limits::STORAGE_BUFFER_BINDINGS, 1),
            gl::SHADER_STORAGE_BUFFER_SIZE if v31 => part(&b.storages, limits::STORAGE_BUFFER_BINDINGS, 2),
            gl::ATOMIC_COUNTER_BUFFER_BINDING if v31 => part(&b.counters, limits::ATOMIC_BUFFER_BINDINGS, 0),
            gl::ATOMIC_COUNTER_BUFFER_START if v31 => part(&b.counters, limits::ATOMIC_BUFFER_BINDINGS, 1),
            gl::ATOMIC_COUNTER_BUFFER_SIZE if v31 => part(&b.counters, limits::ATOMIC_BUFFER_BINDINGS, 2),
            gl::TRANSFORM_FEEDBACK_BUFFER_BINDING
            | gl::TRANSFORM_FEEDBACK_BUFFER_START
            | gl::TRANSFORM_FEEDBACK_BUFFER_SIZE => {
                let which = match what {
                    gl::TRANSFORM_FEEDBACK_BUFFER_BINDING => 0,
                    gl::TRANSFORM_FEEDBACK_BUFFER_START => 1,
                    _ => 2,
                };
                part(&self.feedback.current().buffers.clone(), limits::FEEDBACK_BUFFERS, which)
            }
            gl::MAX_COMPUTE_WORK_GROUP_COUNT if v31 && i < 3 => size(limits::COMPUTE_GROUPS),
            gl::MAX_COMPUTE_WORK_GROUP_SIZE if v31 && i < 3 => size(limits::COMPUTE_GROUP_SIZE[i]),
            gl::MAX_COMPUTE_WORK_GROUP_COUNT | gl::MAX_COMPUTE_WORK_GROUP_SIZE if v31 => Err(bad),
            gl::SAMPLE_MASK_VALUE if v31 => {
                if i > 0 {
                    Err(bad)
                } else {
                    one(self.state.sample_mask as i32)
                }
            }
            gl::VERTEX_BINDING_BUFFER
            | gl::VERTEX_BINDING_DIVISOR
            | gl::VERTEX_BINDING_OFFSET
            | gl::VERTEX_BINDING_STRIDE
                if v31 =>
            {
                let own = self.vertices.current().bindings.get(i).ok_or(bad)?;
                match what {
                    gl::VERTEX_BINDING_BUFFER => one(own.buffer.name),
                    gl::VERTEX_BINDING_DIVISOR => one(own.divisor),
                    gl::VERTEX_BINDING_OFFSET => one(own.offset as i64),
                    _ => one(own.stride),
                }
            }
            gl::IMAGE_BINDING_NAME
            | gl::IMAGE_BINDING_LEVEL
            | gl::IMAGE_BINDING_LAYERED
            | gl::IMAGE_BINDING_LAYER
            | gl::IMAGE_BINDING_ACCESS
            | gl::IMAGE_BINDING_FORMAT
                if v31 =>
            {
                let own = self.textures.images.get(i).ok_or(bad)?;
                match what {
                    gl::IMAGE_BINDING_NAME => one(own.texture.name),
                    gl::IMAGE_BINDING_LEVEL => one(own.level),
                    gl::IMAGE_BINDING_LAYERED => Ok(Values::Bool(vec![own.layered])),
                    gl::IMAGE_BINDING_LAYER => one(own.layer),
                    gl::IMAGE_BINDING_ACCESS => one(own.access),
                    _ => one(own.format),
                }
            }
            gl::COLOR_WRITEMASK if self.version >= 32 => {
                let mask = self.state.raster.color_mask.get(i).ok_or(bad)?;
                Ok(Values::Bool((0..4).map(|b| mask >> b & 1 != 0).collect()))
            }
            gl::BLEND_SRC_RGB
            | gl::BLEND_SRC_ALPHA
            | gl::BLEND_DST_RGB
            | gl::BLEND_DST_ALPHA
            | gl::BLEND_EQUATION_RGB
            | gl::BLEND_EQUATION_ALPHA
                if self.version >= 32 =>
            {
                let blend = self.state.blend.get(i).ok_or(bad)?;
                one(match what {
                    gl::BLEND_SRC_RGB => factor_name(blend.source[0]),
                    gl::BLEND_SRC_ALPHA => factor_name(blend.source[1]),
                    gl::BLEND_DST_RGB => factor_name(blend.target[0]),
                    gl::BLEND_DST_ALPHA => factor_name(blend.target[1]),
                    gl::BLEND_EQUATION_RGB => self.blend_equation_name(i, 0),
                    _ => self.blend_equation_name(i, 1),
                })
            }
            _ => fail(gl::INVALID_ENUM),
        }
    }

    /// `glGetInternalformativ`
    pub(crate) fn format_numbers(&self, target: u32, name: u32, what: u32) -> Gl<Vec<i32>> {
        let known = matches!(target, gl::RENDERBUFFER)
            || (self.version >= 31
                && matches!(target, gl::TEXTURE_2D_MULTISAMPLE | gl::TEXTURE_2D_MULTISAMPLE_ARRAY));
        let i = format::find(name).filter(|i| i.renderable && known).ok_or(Stop::Error(gl::INVALID_ENUM))?;
        let whole = matches!(i.format.class(), format::Class::Int | format::Class::Uint);
        let samples = if whole && self.version < 31 { vec![] } else { vec![limits::SAMPLES as i32] };
        match what {
            gl::NUM_SAMPLE_COUNTS => Ok(vec![samples.len() as i32]),
            gl::SAMPLES => Ok(samples),
            _ => fail(gl::INVALID_ENUM),
        }
    }
}

fn binding_place(what: u32) -> Option<usize> {
    let names = [
        gl::TEXTURE_BINDING_2D,
        gl::TEXTURE_BINDING_CUBE_MAP,
        gl::TEXTURE_BINDING_3D,
        gl::TEXTURE_BINDING_2D_ARRAY,
        gl::TEXTURE_BINDING_EXTERNAL_OES,
        gl::TEXTURE_BINDING_2D_MULTISAMPLE,
        gl::TEXTURE_BINDING_2D_MULTISAMPLE_ARRAY,
        gl::TEXTURE_BINDING_BUFFER,
        gl::TEXTURE_BINDING_CUBE_MAP_ARRAY,
    ];
    names.iter().position(|n| *n == what)
}
