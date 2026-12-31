//! Functions of version 3.0.

use super::es2::{
    attribute_numbers, direct, listed, matrix, put_active, put_settings, settings, uniform_numbers,
};
use super::{Args, Function, Gl, Stop, function};
use crate::context::Context;
use crate::context::draw::Call;
use crate::context::sampler::Setting;
use crate::gl;
use crate::glsl::types::Scalar;
use crate::pixels::convert::Outside;
use crate::pixels::format::Class;

fn done(r: Gl<()>) -> Gl<u64> {
    r.map(|()| 0)
}

fn four(a: &Args<'_>, first: usize) -> [i32; 4] {
    std::array::from_fn(|i| a.i(first + i))
}

/// Several texts behind an address of addresses.
pub(super) fn texts(a: &Args<'_>, at: usize, count: i32) -> Gl<Vec<String>> {
    let count = usize::try_from(count).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
    (0..count).map(|i| Ok(String::from_utf8_lossy(&a.text_of_pointer(at, i, None)?).into_owned())).collect()
}

/// `glClearBuffer...v`: one number for depth and stencil, four for a color.
fn clear(c: &mut Context, a: &Args<'_>, class: Class) -> Gl<u64> {
    let count = if a.u(0) == gl::COLOR { 4 } else { 1 };
    let mut value = [0; 4];
    value[..count].copy_from_slice(&a.list::<u32>(2, count)?);
    done(c.clear_buffer(a.u(0), a.i(1), value, class))
}

fn whole_value(c: &mut Context, a: &Args<'_>, scalar: Scalar) -> Gl<u64> {
    done(c.attribute_value(a.u(0), scalar, &[a.u(1), a.u(2), a.u(3), a.u(4)]))
}

fn whole_values(c: &mut Context, a: &Args<'_>, scalar: Scalar) -> Gl<u64> {
    done(c.attribute_value(a.u(0), scalar, &a.list::<u32>(1, 4)?))
}

pub const FUNCTIONS: &[Function] = &[
    function("glEGLImageTargetTexture2D", "il", 'v', |c, a| done(c.image_target(a.u(0), a.address(1)))),
    function("glEGLImageTargetRenderbufferStorage", "il", 'v', |c, a| {
        done(c.image_target_renderbuffer(a.u(0), a.address(1)))
    }),
    function("glReadBuffer", "i", 'v', |c, a| {
        c.since(30)?;
        done(c.read_buffer(a.u(0)))
    }),
    function("glDrawRangeElements", "iiiiip", 'v', |c, a| {
        if a.u(2) < a.u(1) {
            return Err(gl::INVALID_VALUE.into());
        }
        let call =
            Call { mode: a.u(0), first: 0, count: a.i(3), indices: Some((a.u(4), 5)), base: 0, instances: 1 };
        done(c.draw(a, call))
    }),
    function("glTexImage3D", "iiiiiiiiip", 'v', |c, a| {
        deep(a.u(0))?;
        let (size, o) = ([a.i(3), a.i(4), a.i(5)], Outside { format: a.u(7), ty: a.u(8) });
        done(c.texture_image(a, 9, a.u(0), a.i(1), a.u(2), size, a.i(6), o))
    }),
    function("glTexSubImage3D", "iiiiiiiiiip", 'v', |c, a| {
        deep(a.u(0))?;
        let (place, size) = ([a.i(2), a.i(3), a.i(4)], [a.i(5), a.i(6), a.i(7)]);
        done(c.texture_sub_image(a, 10, a.u(0), a.i(1), place, size, Outside { format: a.u(8), ty: a.u(9) }))
    }),
    function("glCopyTexSubImage3D", "iiiiiiiii", 'v', |c, a| {
        deep(a.u(0))?;
        done(c.copy_texture_part(a.u(0), a.i(1), [a.i(2), a.i(3), a.i(4)], four(a, 5)))
    }),
    function("glCompressedTexImage3D", "iiiiiiiip", 'v', |c, a| {
        deep(a.u(0))?;
        let size = [a.i(3), a.i(4), a.i(5)];
        done(c.compressed_image(a, 8, a.u(0), a.i(1), a.u(2), size, a.i(6), a.i(7)))
    }),
    function("glCompressedTexSubImage3D", "iiiiiiiiiip", 'v', |c, a| {
        deep(a.u(0))?;
        let (place, size) = ([a.i(2), a.i(3), a.i(4)], [a.i(5), a.i(6), a.i(7)]);
        done(c.compressed_sub_image(a, 10, a.u(0), a.i(1), place, size, a.u(8), a.i(9)))
    }),
    function("glGenQueries", "ip", 'v', |c, a| Context::generate(a, &mut c.queries.names)),
    function("glDeleteQueries", "ip", 'v', |c, a| {
        c.delete_queries(&Context::deleted(a)?);
        Ok(0)
    }),
    function("glIsQuery", "i", 'i', |c, a| Ok(c.queries.names.is_made(a.u(0)).into())),
    function("glBeginQuery", "ii", 'v', |c, a| done(c.begin_query(a.u(0), a.u(1)))),
    function("glEndQuery", "i", 'v', |c, a| done(c.end_query(a.u(0)))),
    function("glGetQueryiv", "iip", 'v', |c, a| {
        a.put(2, &[c.query_parameter(a.u(0), a.u(1))?])?;
        Ok(0)
    }),
    function("glGetQueryObjectuiv", "iip", 'v', |c, a| {
        a.put(2, &[c.query_result(a.u(0), a.u(1))?])?;
        Ok(0)
    }),
    function("glUnmapBuffer", "i", 'i', |c, a| c.unmap_buffer(a.u(0))),
    // The older function maps all bytes for writing.
    function("glMapBuffer", "ii", 'p', |c, a| {
        if a.u(1) != gl::WRITE_ONLY {
            return Err(gl::INVALID_ENUM.into());
        }
        let size = c.buffer_parameter(a.u(0), gl::BUFFER_SIZE)?;
        c.map_buffer(a.u(0), 0, size, gl::MAP_WRITE_BIT, a.memory())
    }),
    function("glGetBufferPointerv", "iip", 'v', |c, a| {
        if a.u(1) != gl::BUFFER_MAP_POINTER {
            return Err(gl::INVALID_ENUM.into());
        }
        a.put_address(2, c.buffer_pointer(a.u(0))?)?;
        Ok(0)
    }),
    function("glDrawBuffers", "ip", 'v', |c, a| {
        let count = usize::try_from(a.i(0)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
        done(c.draw_buffers(&a.list::<u32>(1, count)?))
    }),
    function("glUniformMatrix2x3fv", "iiip", 'v', |c, a| matrix(c, a, None, 0, 2, 3)),
    function("glUniformMatrix3x2fv", "iiip", 'v', |c, a| matrix(c, a, None, 0, 3, 2)),
    function("glUniformMatrix2x4fv", "iiip", 'v', |c, a| matrix(c, a, None, 0, 2, 4)),
    function("glUniformMatrix4x2fv", "iiip", 'v', |c, a| matrix(c, a, None, 0, 4, 2)),
    function("glUniformMatrix3x4fv", "iiip", 'v', |c, a| matrix(c, a, None, 0, 3, 4)),
    function("glUniformMatrix4x3fv", "iiip", 'v', |c, a| matrix(c, a, None, 0, 4, 3)),
    function("glBlitFramebuffer", "iiiiiiiiii", 'v', |c, a| {
        done(c.blit_framebuffer(four(a, 0), four(a, 4), a.u(8), a.u(9)))
    }),
    function("glRenderbufferStorageMultisample", "iiiii", 'v', |c, a| {
        done(c.renderbuffer_storage(a.u(0), a.i(1), a.u(2), [a.i(3), a.i(4)]))
    }),
    function("glFramebufferTextureLayer", "iiiii", 'v', |c, a| {
        done(c.framebuffer_layer(a.u(0), a.u(1), a.u(2), a.i(3), Some(a.i(4))))
    }),
    function("glMapBufferRange", "illi", 'p', |c, a| {
        c.map_buffer(a.u(0), a.l(1), a.l(2), a.u(3), a.memory())
    }),
    function("glFlushMappedBufferRange", "ill", 'v', |c, a| done(c.flush_mapped(a.u(0), a.l(1), a.l(2)))),
    function("glBindVertexArray", "i", 'v', |c, a| done(c.bind_vertex_array(a.u(0)))),
    function("glDeleteVertexArrays", "ip", 'v', |c, a| {
        c.delete_vertex_arrays(&Context::deleted(a)?);
        Ok(0)
    }),
    function("glGenVertexArrays", "ip", 'v', |c, a| Context::generate(a, &mut c.vertices.names)),
    function("glIsVertexArray", "i", 'i', |c, a| Ok(c.vertices.names.is_made(a.u(0)).into())),
    function("glGetIntegeri_v", "iip", 'v', |c, a| {
        let list: Vec<i32> = c.get_indexed(a.u(0), a.u(1))?.ints().iter().map(|v| *v as i32).collect();
        a.put(2, &list)?;
        Ok(0)
    }),
    function("glBeginTransformFeedback", "i", 'v', |c, a| done(c.begin_feedback(a.u(0)))),
    function("glEndTransformFeedback", "", 'v', |c, _| done(c.end_feedback())),
    function("glBindBufferRange", "iiill", 'v', |c, a| {
        done(c.bind_indexed(a.u(0), a.u(1), a.u(2), Some((a.l(3), a.l(4)))))
    }),
    function("glBindBufferBase", "iii", 'v', |c, a| done(c.bind_indexed(a.u(0), a.u(1), a.u(2), None))),
    function("glTransformFeedbackVaryings", "iipi", 'v', |c, a| {
        // The list can be shorter than a number that is too large.
        if a.u(3) == gl::SEPARATE_ATTRIBS && a.i(1) > crate::limits::FEEDBACK_BUFFERS as i32 {
            return Err(gl::INVALID_VALUE.into());
        }
        done(c.capture_outputs(a.u(0), texts(a, 2, a.i(1))?, a.u(3)))
    }),
    function("glGetTransformFeedbackVarying", "iiipppp", 'v', |c, a| {
        put_active(a, c.captured_output(a.u(0), a.u(1))?)
    }),
    function("glVertexAttribIPointer", "iiiip", 'v', |c, a| {
        done(c.attribute_pointer(a, 4, a.u(0), a.i(1), a.u(2), false, true, a.i(3)))
    }),
    function("glGetVertexAttribIiv", "iip", 'v', |c, a| {
        a.put(2, &attribute_numbers(c, a, true)?)?;
        Ok(0)
    }),
    function("glGetVertexAttribIuiv", "iip", 'v', |c, a| {
        a.put(2, &attribute_numbers(c, a, true)?)?;
        Ok(0)
    }),
    function("glVertexAttribI4i", "iiiii", 'v', |c, a| whole_value(c, a, Scalar::Int)),
    function("glVertexAttribI4ui", "iiiii", 'v', |c, a| whole_value(c, a, Scalar::Uint)),
    function("glVertexAttribI4iv", "ip", 'v', |c, a| whole_values(c, a, Scalar::Int)),
    function("glVertexAttribI4uiv", "ip", 'v', |c, a| whole_values(c, a, Scalar::Uint)),
    function("glGetUniformuiv", "iip", 'v', |c, a| {
        a.put(2, &uniform_numbers(c, a, false)?)?;
        Ok(0)
    }),
    function("glGetFragDataLocation", "ip", 'i', |c, a| {
        c.output_location(a.u(0), &a.text(1)?).map(|v| v as u32 as u64)
    }),
    function("glUniform1ui", "ii", 'v', |c, a| direct::<1>(c, a, None, 0, Scalar::Uint)),
    function("glUniform2ui", "iii", 'v', |c, a| direct::<2>(c, a, None, 0, Scalar::Uint)),
    function("glUniform3ui", "iiii", 'v', |c, a| direct::<3>(c, a, None, 0, Scalar::Uint)),
    function("glUniform4ui", "iiiii", 'v', |c, a| direct::<4>(c, a, None, 0, Scalar::Uint)),
    function("glUniform1uiv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Uint, 1)),
    function("glUniform2uiv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Uint, 2)),
    function("glUniform3uiv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Uint, 3)),
    function("glUniform4uiv", "iip", 'v', |c, a| listed(c, a, None, 0, Scalar::Uint, 4)),
    function("glClearBufferiv", "iip", 'v', |c, a| clear(c, a, Class::Int)),
    function("glClearBufferuiv", "iip", 'v', |c, a| clear(c, a, Class::Uint)),
    function("glClearBufferfv", "iip", 'v', |c, a| clear(c, a, Class::Float)),
    function("glClearBufferfi", "iifi", 'v', |c, a| {
        done(c.clear_buffer(a.u(0), a.i(1), [a.u(2), a.u(3), 0, 0], Class::Depth))
    }),
    function("glGetStringi", "ii", 'p', |c, a| {
        let text = c.text_at(a.u(0), a.u(1))?;
        c.strings.address(text, a.memory())
    }),
    function("glCopyBufferSubData", "iilll", 'v', |c, a| {
        done(c.copy_buffer(a.u(0), a.u(1), [a.l(2), a.l(3), a.l(4)]))
    }),
    function("glGetUniformIndices", "iipp", 'v', |c, a| {
        a.put(3, &c.uniform_indices(a.u(0), &texts(a, 2, a.i(1))?)?)?;
        Ok(0)
    }),
    function("glGetActiveUniformsiv", "iipip", 'v', |c, a| {
        let count = usize::try_from(a.i(1)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
        a.put(4, &c.uniform_numbers(a.u(0), &a.list::<u32>(2, count)?, a.u(3))?)?;
        Ok(0)
    }),
    function("glGetUniformBlockIndex", "ip", 'i', |c, a| c.block_index(a.u(0), &a.text(1)?).map(u64::from)),
    function("glGetActiveUniformBlockiv", "iiip", 'v', |c, a| {
        a.put(3, &c.block_numbers(a.u(0), a.u(1), a.u(2))?)?;
        Ok(0)
    }),
    function("glGetActiveUniformBlockName", "iiipp", 'v', |c, a| {
        done(a.put_text(4, a.i(2), 3, &c.block_name(a.u(0), a.u(1))?))
    }),
    function("glUniformBlockBinding", "iii", 'v', |c, a| done(c.bind_block(a.u(0), a.u(1), a.u(2)))),
    function("glDrawArraysInstanced", "iiii", 'v', |c, a| {
        let call =
            Call { mode: a.u(0), first: a.i(1), count: a.i(2), indices: None, base: 0, instances: a.i(3) };
        done(c.draw(a, call))
    }),
    function("glDrawElementsInstanced", "iiipi", 'v', |c, a| {
        let indices = Some((a.u(2), 3));
        done(c.draw(a, Call { mode: a.u(0), first: 0, count: a.i(1), indices, base: 0, instances: a.i(4) }))
    }),
    function("glFenceSync", "ii", 'l', |c, a| c.fence_sync(a.u(0), a.u(1))),
    function("glIsSync", "l", 'i', |c, a| Ok(c.is_sync(a.address(0)).into())),
    function("glDeleteSync", "l", 'v', |c, a| done(c.delete_sync(a.address(0)))),
    function("glClientWaitSync", "liq", 'i', |c, a| {
        c.client_wait(a.address(0), a.u(1), a.address(2)).map(u64::from)
    }),
    function("glWaitSync", "liq", 'v', |c, a| done(c.server_wait(a.address(0), a.u(1), a.address(2)))),
    function("glGetInteger64v", "ip", 'v', |c, a| {
        a.put(1, &c.get(a.u(0))?.ints())?;
        Ok(0)
    }),
    function("glGetSynciv", "liipp", 'v', |c, a| {
        let value = c.sync_parameter(a.address(0), a.u(1))?;
        if a.i(2) < 0 {
            return Err(gl::INVALID_VALUE.into());
        }
        a.put_if(3, 1i32)?;
        if a.i(2) > 0 {
            a.put(4, &[value])?;
        }
        Ok(0)
    }),
    function("glGetInteger64i_v", "iip", 'v', |c, a| {
        a.put(2, &c.get_indexed(a.u(0), a.u(1))?.ints())?;
        Ok(0)
    }),
    function("glGetBufferParameteri64v", "iip", 'v', |c, a| {
        a.put(2, &[c.buffer_parameter(a.u(0), a.u(1))?])?;
        Ok(0)
    }),
    function("glGenSamplers", "ip", 'v', |c, a| Context::generate(a, &mut c.shared.samplers.lock())),
    function("glDeleteSamplers", "ip", 'v', |c, a| {
        c.delete_samplers(&Context::deleted(a)?);
        Ok(0)
    }),
    function("glIsSampler", "i", 'i', |c, a| Ok(c.shared.samplers.lock().is_taken(a.u(0)).into())),
    function("glBindSampler", "ii", 'v', |c, a| done(c.bind_sampler(a.u(0), a.u(1)))),
    function("glSamplerParameteri", "iii", 'v', |c, a| {
        done(c.sampler_parameter(a.u(0), a.u(1), &[Setting::Int(a.i(2))]))
    }),
    function("glSamplerParameteriv", "iip", 'v', |c, a| {
        done(c.sampler_parameter(a.u(0), a.u(1), &settings(a, a.u(1), 2, false)?))
    }),
    function("glSamplerParameterf", "iif", 'v', |c, a| {
        done(c.sampler_parameter(a.u(0), a.u(1), &[Setting::Float(a.f(2))]))
    }),
    function("glSamplerParameterfv", "iip", 'v', |c, a| {
        done(c.sampler_parameter(a.u(0), a.u(1), &settings(a, a.u(1), 2, true)?))
    }),
    function("glGetSamplerParameteriv", "iip", 'v', |c, a| {
        put_settings(a, 2, false, &c.get_sampler_parameter(a.u(0), a.u(1))?)
    }),
    function("glGetSamplerParameterfv", "iip", 'v', |c, a| {
        put_settings(a, 2, true, &c.get_sampler_parameter(a.u(0), a.u(1))?)
    }),
    function("glVertexAttribDivisor", "ii", 'v', |c, a| done(c.attribute_divisor(a.u(0), a.u(1)))),
    function("glBindTransformFeedback", "ii", 'v', |c, a| done(c.bind_feedback(a.u(0), a.u(1)))),
    function("glDeleteTransformFeedbacks", "ip", 'v', |c, a| done(c.delete_feedbacks(&Context::deleted(a)?))),
    function("glGenTransformFeedbacks", "ip", 'v', |c, a| Context::generate(a, &mut c.feedback.names)),
    function("glIsTransformFeedback", "i", 'i', |c, a| Ok(c.feedback.names.is_made(a.u(0)).into())),
    function("glPauseTransformFeedback", "", 'v', |c, _| done(c.pause_feedback(true))),
    function("glResumeTransformFeedback", "", 'v', |c, _| done(c.pause_feedback(false))),
    // There are no formats for programs as bytes, and the program can ask how many there are.
    function("glGetProgramBinary", "iippp", 'v', |_, a| {
        a.put_if(2, 0i32)?;
        Err(gl::INVALID_OPERATION.into())
    }),
    function("glProgramBinary", "iipi", 'v', |_, _| Err(gl::INVALID_ENUM.into())),
    function("glProgramParameteri", "iii", 'v', |c, a| {
        let (what, value) = (a.u(1), a.i(2));
        if !matches!(value, 0 | 1) {
            return Err(gl::INVALID_VALUE.into());
        }
        done(c.with_program(a.u(0), |p| {
            match what {
                gl::PROGRAM_BINARY_RETRIEVABLE_HINT => p.retrievable = value == 1,
                gl::PROGRAM_SEPARABLE => p.separable = value == 1,
                _ => return Err(gl::INVALID_ENUM.into()),
            }
            Ok(())
        }))
    }),
    function("glInvalidateFramebuffer", "iip", 'v', |c, a| {
        let count = usize::try_from(a.i(1)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
        done(c.invalidate(a.u(0), &a.list::<u32>(2, count)?, true))
    }),
    function("glDiscardFramebuffer", "iip", 'v', |c, a| {
        let count = usize::try_from(a.i(1)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
        done(c.invalidate(a.u(0), &a.list::<u32>(2, count)?, true))
    }),
    function("glInvalidateSubFramebuffer", "iipiiii", 'v', |c, a| {
        let count = usize::try_from(a.i(1)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
        if a.i(5) < 0 || a.i(6) < 0 {
            return Err(gl::INVALID_VALUE.into());
        }
        done(c.invalidate(a.u(0), &a.list::<u32>(2, count)?, false))
    }),
    function("glTexStorage2D", "iiiii", 'v', |c, a| {
        if !matches!(a.u(0), gl::TEXTURE_2D | gl::TEXTURE_CUBE_MAP) {
            return Err(gl::INVALID_ENUM.into());
        }
        done(c.texture_storage(a.u(0), a.i(1), a.u(2), [a.i(3), a.i(4), 1], 1, true))
    }),
    function("glTexStorage3D", "iiiiii", 'v', |c, a| {
        deep(a.u(0))?;
        done(c.texture_storage(a.u(0), a.i(1), a.u(2), [a.i(3), a.i(4), a.i(5)], 1, true))
    }),
    function("glGetInternalformativ", "iiiip", 'v', |c, a| {
        let list = c.format_numbers(a.u(0), a.u(1), a.u(2))?;
        let count = usize::try_from(a.i(3)).map_err(|_| Stop::Error(gl::INVALID_VALUE))?;
        a.put(4, &list[..list.len().min(count)])?;
        Ok(0)
    }),
];

/// The targets of functions for textures with a depth or layers.
fn deep(target: u32) -> Gl<()> {
    if matches!(target, gl::TEXTURE_3D | gl::TEXTURE_2D_ARRAY | gl::TEXTURE_CUBE_MAP_ARRAY) {
        Ok(())
    } else {
        Err(gl::INVALID_ENUM.into())
    }
}
