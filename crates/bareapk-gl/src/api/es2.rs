//! Functions of version 2.0, and those that version 1.1 has, too.

use super::{Args, Function, Gl, Run, function};
use crate::context::Context;
use crate::context::draw::Call;
use crate::context::sampler::Setting;
use crate::context::uniform::Given;
use crate::device::Rect;
use crate::gl;
use crate::glsl::types::{Scalar, Shape};
use crate::pixels::convert::Outside;

fn done(r: Gl<()>) -> Gl<u64> {
    r.map(|()| 0)
}

fn rect(a: &Args<'_>) -> Rect {
    Rect::new(a.i(0), a.i(1), a.i(2), a.i(3))
}

/// `glUniform3f` and the like: the numbers are the arguments from `first` on.
pub(super) fn direct<const N: usize>(
    c: &mut Context,
    a: &Args<'_>,
    program: Option<u32>,
    first: usize,
    scalar: Scalar,
) -> Gl<u64> {
    let words: [u32; N] = std::array::from_fn(|i| a.u(first + 1 + i));
    let given = Given { shape: Shape::vector(scalar, N as u8), transpose: false, words: &words };
    done(c.uniform(program, a.i(first), 1, given))
}

/// `glUniform3fv` and the like: location, count and address from `first` on.
pub(super) fn listed(
    c: &mut Context,
    a: &Args<'_>,
    program: Option<u32>,
    first: usize,
    scalar: Scalar,
    rows: u8,
) -> Gl<u64> {
    let count = a.i(first + 1);
    let words = a.list::<u32>(first + 2, count.max(0) as usize * rows as usize)?;
    let given = Given { shape: Shape::vector(scalar, rows), transpose: false, words: &words };
    done(c.uniform(program, a.i(first), count, given))
}

pub(super) fn matrix(
    c: &mut Context,
    a: &Args<'_>,
    program: Option<u32>,
    first: usize,
    columns: u8,
    rows: u8,
) -> Gl<u64> {
    let count = a.i(first + 1);
    let shape = Shape::new(Scalar::Float, columns, rows);
    let words = a.list::<u32>(first + 3, count.max(0) as usize * shape.components())?;
    let given = Given { shape, transpose: a.b(first + 2), words: &words };
    done(c.uniform(program, a.i(first), count, given))
}

fn value(c: &mut Context, a: &Args<'_>, count: usize) -> Gl<u64> {
    let words: Vec<u32> = (0..count).map(|i| a.u(1 + i)).collect();
    done(c.attribute_value(a.u(0), Scalar::Float, &words))
}

fn values(c: &mut Context, a: &Args<'_>, count: usize) -> Gl<u64> {
    let words = a.list::<u32>(1, count)?;
    done(c.attribute_value(a.u(0), Scalar::Float, &words))
}

/// Settings behind an address. A border and a part have four of them.
pub(super) fn settings(a: &Args<'_>, what: u32, at: usize, float: bool) -> Gl<Vec<Setting>> {
    let count = if matches!(what, gl::TEXTURE_BORDER_COLOR | gl::TEXTURE_CROP_RECT_OES) { 4 } else { 1 };
    Ok(if float {
        a.list::<f32>(at, count)?.iter().map(|v| Setting::Float(*v)).collect()
    } else {
        a.list::<i32>(at, count)?.iter().map(|v| Setting::Int(*v)).collect()
    })
}

pub(super) fn put_settings(a: &Args<'_>, at: usize, float: bool, list: &[Setting]) -> Gl<u64> {
    if float {
        a.put(at, &list.iter().map(|v| v.float()).collect::<Vec<_>>())?;
    } else {
        a.put(at, &list.iter().map(|v| v.int()).collect::<Vec<_>>())?;
    }
    Ok(0)
}

/// The same for functions that take the color of a border as whole numbers.
pub(super) fn whole_settings(a: &Args<'_>, what: u32, at: usize) -> Gl<Vec<Setting>> {
    if what == gl::TEXTURE_BORDER_COLOR {
        return Ok(a.list::<u32>(at, 4)?.iter().map(|v| Setting::Bits(*v)).collect());
    }
    settings(a, what, at, false)
}

pub(super) fn put_whole_settings(a: &Args<'_>, at: usize, list: &[Setting]) -> Gl<u64> {
    let whole = |v: &Setting| if let Setting::Bits(bits) = v { *bits as i32 } else { v.int() };
    a.put(at, &list.iter().map(whole).collect::<Vec<_>>())?;
    Ok(0)
}

/// Name, length, size and type of an attribute or uniform: arguments 2 to 6.
pub(super) fn put_active(a: &Args<'_>, (name, size, ty): (String, i32, u32)) -> Gl<u64> {
    a.put_text(6, a.i(2), 3, &name)?;
    a.put_if(4, size)?;
    a.put_if(5, ty)?;
    Ok(0)
}

/// The numbers of an attribute. The current value has four.
pub(super) fn attribute_numbers(c: &mut Context, a: &Args<'_>, bits: bool) -> Gl<Vec<u32>> {
    Ok(match c.attribute_parameter(a.u(0), a.u(1))? {
        Some(v) if bits => vec![v as u32],
        Some(v) => vec![(v as f32).to_bits()],
        None => c.vertices.constants[a.u(0) as usize].bits.to_vec(),
    })
}

pub(super) fn uniform_numbers(c: &mut Context, a: &Args<'_>, float: bool) -> Gl<Vec<u32>> {
    let (scalar, words) = c.get_uniform(a.u(0), a.i(1))?;
    Ok(words
        .into_iter()
        .map(|w| match (scalar, float) {
            (Scalar::Float, false) => f32::from_bits(w).round() as i32 as u32,
            (Scalar::Int, true) => (w as i32 as f32).to_bits(),
            (Scalar::Uint | Scalar::Bool, true) => (w as f32).to_bits(),
            _ => w,
        })
        .collect())
}

fn plain(mode: u32, first: i32, count: i32) -> Call {
    Call { mode, first, count, indices: None, base: 0, instances: 1 }
}

const NOTHING: Run = |_, _| Ok(0);

pub const FUNCTIONS: &[Function] = &[
    function("glActiveTexture", "i", 'v', |c, a| done(c.active_texture(a.u(0)))),
    function("glAttachShader", "ii", 'v', |c, a| done(c.attach_shader(a.u(0), a.u(1)))),
    function("glBindAttribLocation", "iip", 'v', |c, a| done(c.bind_attribute(a.u(0), a.u(1), a.text(2)?))),
    function("glBindBuffer", "ii", 'v', |c, a| done(c.bind_buffer(a.u(0), a.u(1)))),
    function("glBindFramebuffer", "ii", 'v', |c, a| done(c.bind_framebuffer(a.u(0), a.u(1)))),
    function("glBindRenderbuffer", "ii", 'v', |c, a| done(c.bind_renderbuffer(a.u(0), a.u(1)))),
    function("glBindTexture", "ii", 'v', |c, a| done(c.bind_texture(a.u(0), a.u(1)))),
    function("glBlendColor", "ffff", 'v', |c, a| {
        c.state.blend_color = [0, 1, 2, 3].map(|i| a.f(i));
        Ok(0)
    }),
    function("glBlendEquation", "i", 'v', |c, a| done(c.whole_blend_equation(None, a.u(0)))),
    function("glBlendEquationSeparate", "ii", 'v', |c, a| done(c.blend_equation(None, a.u(0), a.u(1)))),
    function("glBlendFunc", "ii", 'v', |c, a| done(c.blend_function(None, [a.u(0), a.u(1), a.u(0), a.u(1)]))),
    function("glBlendFuncSeparate", "iiii", 'v', |c, a| {
        done(c.blend_function(None, [a.u(0), a.u(1), a.u(2), a.u(3)]))
    }),
    function("glBufferData", "ilpi", 'v', |c, a| done(c.buffer_data(a))),
    function("glBufferSubData", "illp", 'v', |c, a| done(c.buffer_sub_data(a))),
    function("glCheckFramebufferStatus", "i", 'i', |c, a| c.framebuffer_status(a.u(0)).map(u64::from)),
    function("glClear", "i", 'v', |c, a| done(c.clear(a.u(0)))),
    function("glClearColor", "ffff", 'v', |c, a| {
        c.state.clear_color = [0, 1, 2, 3].map(|i| a.f(i));
        Ok(0)
    }),
    function("glClearDepthf", "f", 'v', |c, a| {
        c.state.clear_depth = a.f(0).clamp(0.0, 1.0);
        Ok(0)
    }),
    function("glClearStencil", "i", 'v', |c, a| {
        c.state.clear_stencil = a.i(0);
        Ok(0)
    }),
    function("glColorMask", "iiii", 'v', |c, a| done(c.color_mask(None, [a.b(0), a.b(1), a.b(2), a.b(3)]))),
    function("glCompileShader", "i", 'v', |c, a| done(c.compile_shader(a.u(0)))),
    function("glCompressedTexImage2D", "iiiiiiip", 'v', |c, a| {
        let size = [a.i(3), a.i(4), 1];
        done(c.compressed_image(a, 7, a.u(0), a.i(1), a.u(2), size, a.i(5), a.i(6)))
    }),
    function("glCompressedTexSubImage2D", "iiiiiiiip", 'v', |c, a| {
        let (place, size) = ([a.i(2), a.i(3), 0], [a.i(4), a.i(5), 1]);
        done(c.compressed_sub_image(a, 8, a.u(0), a.i(1), place, size, a.u(6), a.i(7)))
    }),
    function("glCopyTexImage2D", "iiiiiiii", 'v', |c, a| {
        done(c.copy_texture_image(a.u(0), a.i(1), a.u(2), [a.i(3), a.i(4), a.i(5), a.i(6)], a.i(7)))
    }),
    function("glCopyTexSubImage2D", "iiiiiiii", 'v', |c, a| {
        let part = [a.i(4), a.i(5), a.i(6), a.i(7)];
        done(c.copy_texture_part(a.u(0), a.i(1), [a.i(2), a.i(3), 0], part))
    }),
    function("glCreateProgram", "", 'i', |c, _| Ok(c.create_program().into())),
    function("glCreateShader", "i", 'i', |c, a| c.create_shader(a.u(0)).map(u64::from)),
    function("glCullFace", "i", 'v', |c, a| done(c.cull_face(a.u(0)))),
    function("glDeleteBuffers", "ip", 'v', |c, a| {
        c.delete_buffers(&Context::deleted(a)?);
        Ok(0)
    }),
    function("glDeleteFramebuffers", "ip", 'v', |c, a| {
        c.delete_framebuffers(&Context::deleted(a)?);
        Ok(0)
    }),
    function("glDeleteProgram", "i", 'v', |c, a| done(c.delete_program(a.u(0)))),
    function("glDeleteRenderbuffers", "ip", 'v', |c, a| {
        c.delete_renderbuffers(&Context::deleted(a)?);
        Ok(0)
    }),
    function("glDeleteShader", "i", 'v', |c, a| done(c.delete_shader(a.u(0)))),
    function("glDeleteTextures", "ip", 'v', |c, a| {
        c.delete_textures(&Context::deleted(a)?);
        Ok(0)
    }),
    function("glDepthFunc", "i", 'v', |c, a| done(c.depth_function(a.u(0)))),
    function("glDepthMask", "i", 'v', |c, a| {
        c.depth_mask(a.b(0));
        Ok(0)
    }),
    function("glDepthRangef", "ff", 'v', |c, a| {
        c.set_depth_range(a.f(0), a.f(1));
        Ok(0)
    }),
    function("glDetachShader", "ii", 'v', |c, a| done(c.detach_shader(a.u(0), a.u(1)))),
    function("glDisable", "i", 'v', |c, a| done(c.switch(a.u(0), false))),
    function("glDisableVertexAttribArray", "i", 'v', |c, a| done(c.enable_attribute(a.u(0), false))),
    function("glDrawArrays", "iii", 'v', |c, a| done(c.draw(a, plain(a.u(0), a.i(1), a.i(2))))),
    function("glDrawElements", "iiip", 'v', |c, a| {
        let call = Call { indices: Some((a.u(2), 3)), ..plain(a.u(0), 0, a.i(1)) };
        done(c.draw(a, call))
    }),
    function("glEnable", "i", 'v', |c, a| done(c.switch(a.u(0), true))),
    function("glEnableVertexAttribArray", "i", 'v', |c, a| done(c.enable_attribute(a.u(0), true))),
    function("glFinish", "", 'v', |c, _| {
        c.device.finish();
        Ok(0)
    }),
    function("glFlush", "", 'v', |c, _| {
        c.device.flush();
        Ok(0)
    }),
    function("glFramebufferRenderbuffer", "iiii", 'v', |c, a| {
        done(c.framebuffer_renderbuffer(a.u(0), a.u(1), a.u(2), a.u(3)))
    }),
    function("glFramebufferTexture2D", "iiiii", 'v', |c, a| {
        done(c.framebuffer_texture(a.u(0), a.u(1), a.u(2), a.u(3), a.i(4), 0))
    }),
    function("glFrontFace", "i", 'v', |c, a| done(c.front_face(a.u(0)))),
    function("glGenBuffers", "ip", 'v', |c, a| Context::generate(a, &mut c.shared.buffers.lock())),
    function("glGenerateMipmap", "i", 'v', |c, a| done(c.generate_levels(a.u(0)))),
    function("glGenFramebuffers", "ip", 'v', |c, a| Context::generate(a, &mut c.framebuffers.names)),
    function("glGenRenderbuffers", "ip", 'v', |c, a| {
        Context::generate(a, &mut c.shared.renderbuffers.lock())
    }),
    function("glGenTextures", "ip", 'v', |c, a| Context::generate(a, &mut c.shared.textures.lock())),
    function("glGetActiveAttrib", "iiipppp", 'v', |c, a| {
        if a.i(2) < 0 {
            return Err(gl::INVALID_VALUE.into());
        }
        put_active(a, c.active_attribute(a.u(0), a.u(1))?)
    }),
    function("glGetActiveUniform", "iiipppp", 'v', |c, a| {
        if a.i(2) < 0 {
            return Err(gl::INVALID_VALUE.into());
        }
        put_active(a, c.active_uniform(a.u(0), a.u(1))?)
    }),
    function("glGetAttachedShaders", "iipp", 'v', |c, a| {
        if a.i(1) < 0 {
            return Err(gl::INVALID_VALUE.into());
        }
        let list = c.attached_shaders(a.u(0))?;
        let list = &list[..list.len().min(a.i(1) as usize)];
        a.put_if(2, list.len() as i32)?;
        if !a.is_null(3) {
            a.put(3, list)?;
        }
        Ok(0)
    }),
    function("glGetAttribLocation", "ip", 'i', |c, a| {
        c.attribute_location(a.u(0), &a.text(1)?).map(|v| v as u32 as u64)
    }),
    function("glGetBooleanv", "ip", 'v', |c, a| {
        a.put(1, &c.get(a.u(0))?.bools())?;
        Ok(0)
    }),
    function("glGetBufferParameteriv", "iip", 'v', |c, a| {
        a.put(2, &[c.buffer_parameter(a.u(0), a.u(1))?.min(i32::MAX.into()) as i32])?;
        Ok(0)
    }),
    function("glGetError", "", 'i', |c, _| Ok(c.take_error().into())),
    function("glGetFloatv", "ip", 'v', |c, a| {
        a.put(1, &c.get(a.u(0))?.floats())?;
        Ok(0)
    }),
    function("glGetFramebufferAttachmentParameteriv", "iiip", 'v', |c, a| {
        a.put(3, &[c.attachment_parameter(a.u(0), a.u(1), a.u(2))?])?;
        Ok(0)
    }),
    function("glGetIntegerv", "ip", 'v', |c, a| {
        let list: Vec<i32> = c
            .get(a.u(0))?
            .ints()
            .iter()
            .map(|v| (*v).clamp(i32::MIN.into(), u32::MAX.into()) as i32)
            .collect();
        a.put(1, &list)?;
        Ok(0)
    }),
    function("glGetProgramiv", "iip", 'v', |c, a| {
        a.put(2, &c.program_parameter(a.u(0), a.u(1))?)?;
        Ok(0)
    }),
    function("glGetProgramInfoLog", "iipp", 'v', |c, a| {
        done(a.put_text(3, a.i(1), 2, &c.program_log(a.u(0))?))
    }),
    function("glGetRenderbufferParameteriv", "iip", 'v', |c, a| {
        a.put(2, &[c.renderbuffer_parameter(a.u(0), a.u(1))?])?;
        Ok(0)
    }),
    function("glGetShaderiv", "iip", 'v', |c, a| {
        a.put(2, &[c.shader_parameter(a.u(0), a.u(1))?])?;
        Ok(0)
    }),
    function("glGetShaderInfoLog", "iipp", 'v', |c, a| {
        done(a.put_text(3, a.i(1), 2, &c.shader_words(a.u(0), true)?))
    }),
    function("glGetShaderPrecisionFormat", "iipp", 'v', |_, a| {
        let (range, precision) = Context::precision_format(a.u(0), a.u(1))?;
        a.put(2, &range)?;
        a.put(3, &[precision])?;
        Ok(0)
    }),
    function("glGetShaderSource", "iipp", 'v', |c, a| {
        done(a.put_text(3, a.i(1), 2, &c.shader_words(a.u(0), false)?))
    }),
    function("glGetString", "i", 'p', |c, a| {
        let text = c.text(a.u(0))?;
        c.strings.address(text, a.memory())
    }),
    function("glGetTexParameterfv", "iip", 'v', |c, a| {
        put_settings(a, 2, true, &c.get_texture_parameter(a.u(0), a.u(1))?)
    }),
    function("glGetTexParameteriv", "iip", 'v', |c, a| {
        put_settings(a, 2, false, &c.get_texture_parameter(a.u(0), a.u(1))?)
    }),
    function("glGetUniformfv", "iip", 'v', |c, a| {
        a.put(2, &uniform_numbers(c, a, true)?)?;
        Ok(0)
    }),
    function("glGetUniformiv", "iip", 'v', |c, a| {
        a.put(2, &uniform_numbers(c, a, false)?)?;
        Ok(0)
    }),
    function("glGetUniformLocation", "ip", 'i', |c, a| {
        c.uniform_location(a.u(0), &a.text(1)?).map(|v| v as u32 as u64)
    }),
    function("glGetVertexAttribfv", "iip", 'v', |c, a| {
        a.put(2, &attribute_numbers(c, a, false)?)?;
        Ok(0)
    }),
    function("glGetVertexAttribiv", "iip", 'v', |c, a| {
        let list = attribute_numbers(c, a, true)?;
        // The current value is a float for this function.
        let list = if a.u(1) == gl::CURRENT_VERTEX_ATTRIB {
            list.iter().map(|v| f32::from_bits(*v).round() as i32 as u32).collect()
        } else {
            list
        };
        a.put(2, &list)?;
        Ok(0)
    }),
    function("glGetVertexAttribPointerv", "iip", 'v', |c, a| {
        a.put_address(2, c.attribute_address(a.u(0), a.u(1))?)?;
        Ok(0)
    }),
    function("glHint", "ii", 'v', |c, a| done(c.hint(a.u(0), a.u(1)))),
    function("glIsBuffer", "i", 'i', |c, a| Ok(c.shared.buffers.lock().is_made(a.u(0)).into())),
    function("glIsEnabled", "i", 'i', |c, a| c.is_enabled(a.u(0)).map(u64::from)),
    function("glIsFramebuffer", "i", 'i', |c, a| Ok(c.framebuffers.names.is_made(a.u(0)).into())),
    function("glIsProgram", "i", 'i', |c, a| Ok(c.is_program(a.u(0)).into())),
    function("glIsRenderbuffer", "i", 'i', |c, a| Ok(c.shared.renderbuffers.lock().is_made(a.u(0)).into())),
    function("glIsShader", "i", 'i', |c, a| Ok(c.is_shader(a.u(0)).into())),
    function("glIsTexture", "i", 'i', |c, a| Ok(c.shared.textures.lock().is_made(a.u(0)).into())),
    function("glLineWidth", "f", 'v', |c, a| done(c.set_line_width(a.f(0)))),
    function("glLinkProgram", "i", 'v', |c, a| done(c.link_program(a.u(0)))),
    function("glPixelStorei", "ii", 'v', |c, a| done(c.pixel_store(a.u(0), a.i(1)))),
    function("glPolygonOffset", "ff", 'v', |c, a| {
        c.polygon_offset(a.f(0), a.f(1), 0.0);
        Ok(0)
    }),
    function("glReadPixels", "iiiiiip", 'v', |c, a| {
        let area = [a.i(0), a.i(1), a.i(2), a.i(3)];
        done(c.read_pixels(a, 6, area, Outside { format: a.u(4), ty: a.u(5) }, None))
    }),
    function("glReleaseShaderCompiler", "", 'v', NOTHING),
    function("glRenderbufferStorage", "iiii", 'v', |c, a| {
        done(c.renderbuffer_storage(a.u(0), 0, a.u(1), [a.i(2), a.i(3)]))
    }),
    function("glSampleCoverage", "fi", 'v', |c, a| {
        c.set_sample_coverage(a.f(0), a.b(1));
        Ok(0)
    }),
    function("glScissor", "iiii", 'v', |c, a| done(c.set_scissor(rect(a)))),
    function("glShaderBinary", "ipipi", 'v', |_, _| Err(gl::INVALID_ENUM.into())),
    function("glShaderSource", "iipp", 'v', |c, a| done(c.shader_source(a))),
    function("glStencilFunc", "iii", 'v', |c, a| {
        done(c.stencil_function(gl::FRONT_AND_BACK, a.u(0), a.i(1), a.u(2)))
    }),
    function("glStencilFuncSeparate", "iiii", 'v', |c, a| {
        done(c.stencil_function(a.u(0), a.u(1), a.i(2), a.u(3)))
    }),
    function("glStencilMask", "i", 'v', |c, a| done(c.stencil_mask(gl::FRONT_AND_BACK, a.u(0)))),
    function("glStencilMaskSeparate", "ii", 'v', |c, a| done(c.stencil_mask(a.u(0), a.u(1)))),
    function("glStencilOp", "iii", 'v', |c, a| {
        done(c.stencil_operation(gl::FRONT_AND_BACK, a.u(0), a.u(1), a.u(2)))
    }),
    function("glStencilOpSeparate", "iiii", 'v', |c, a| {
        done(c.stencil_operation(a.u(0), a.u(1), a.u(2), a.u(3)))
    }),
    function("glTexImage2D", "iiiiiiiip", 'v', |c, a| {
        let (size, o) = ([a.i(3), a.i(4), 1], Outside { format: a.u(6), ty: a.u(7) });
        done(c.texture_image(a, 8, a.u(0), a.i(1), a.u(2), size, a.i(5), o))
    }),
    function("glTexParameterf", "iif", 'v', |c, a| {
        done(c.texture_parameter(a.u(0), a.u(1), &[Setting::Float(a.f(2))]))
    }),
    function("glTexParameterfv", "iip", 'v', |c, a| {
        done(c.texture_parameter(a.u(0), a.u(1), &settings(a, a.u(1), 2, true)?))
    }),
    function("glTexParameteri", "iii", 'v', |c, a| {
        done(c.texture_parameter(a.u(0), a.u(1), &[Setting::Int(a.i(2))]))
    }),
    function("glTexParameteriv", "iip", 'v', |c, a| {
        done(c.texture_parameter(a.u(0), a.u(1), &settings(a, a.u(1), 2, false)?))
    }),
    function("glTexSubImage2D", "iiiiiiiip", 'v', |c, a| {
        let (place, size) = ([a.i(2), a.i(3), 0], [a.i(4), a.i(5), 1]);
        done(c.texture_sub_image(a, 8, a.u(0), a.i(1), place, size, Outside { format: a.u(6), ty: a.u(7) }))
    }),
    function("glUniform1f", "if", 'v', |c, a| direct::<1>(c, a, None, 0, Scalar::Float)),
    function("glUniform2f", "iff", 'v', |c, a| direct::<2>(c, a, None, 0, Scalar::Float)),
    function("glUniform3f", "ifff", 'v', |c, a| direct::<3>(c, a, None, 0, Scalar::Float)),
    function("glUniform4f", "iffff", 'v', |c, a| direct::<4>(c, a, None, 0, Scalar::Float)),
    function("glUniform1i", "ii", 'v', |c, a| direct::<1>(c, a, None, 0, Scalar::Int)),
    function("glUniform2i", "iii", 'v', |c, a| direct::<2>(c, a, None, 0, Scalar::Int)),
    function("glUniform3i", "iiii", 'v', |c, a| direct::<3>(c, a, None, 0, Scalar::Int)),
    function("glUniform4i", "iiiii", 'v', |c, a| direct::<4>(c, a, None, 0, Scalar::Int)),
    function("glUniform1fv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Float, 1)),
    function("glUniform2fv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Float, 2)),
    function("glUniform3fv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Float, 3)),
    function("glUniform4fv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Float, 4)),
    function("glUniform1iv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Int, 1)),
    function("glUniform2iv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Int, 2)),
    function("glUniform3iv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Int, 3)),
    function("glUniform4iv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Int, 4)),
    function("glUniformMatrix2fv", "iiip", 'v', |c, a| matrix(c, a, None, 0, 2, 2)),
    function("glUniformMatrix3fv", "iiip", 'v', |c, a| matrix(c, a, None, 0, 3, 3)),
    function("glUniformMatrix4fv", "iiip", 'v', |c, a| matrix(c, a, None, 0, 4, 4)),
    function("glUseProgram", "i", 'v', |c, a| done(c.use_program(a.u(0)))),
    function("glValidateProgram", "i", 'v', |c, a| done(c.validate_program(a.u(0)))),
    function("glVertexAttrib1f", "if", 'v', |c, a| value(c, a, 1)),
    function("glVertexAttrib2f", "iff", 'v', |c, a| value(c, a, 2)),
    function("glVertexAttrib3f", "ifff", 'v', |c, a| value(c, a, 3)),
    function("glVertexAttrib4f", "iffff", 'v', |c, a| value(c, a, 4)),
    function("glVertexAttrib1fv", "ip", 'v', |c, a| values(c, a, 1)),
    function("glVertexAttrib2fv", "ip", 'v', |c, a| values(c, a, 2)),
    function("glVertexAttrib3fv", "ip", 'v', |c, a| values(c, a, 3)),
    function("glVertexAttrib4fv", "ip", 'v', |c, a| values(c, a, 4)),
    function("glVertexAttribPointer", "iiiiip", 'v', |c, a| {
        done(c.attribute_pointer(a, 5, a.u(0), a.i(1), a.u(2), a.b(3), false, a.i(4)))
    }),
    function("glViewport", "iiii", 'v', |c, a| done(c.set_viewport(rect(a)))),
];
