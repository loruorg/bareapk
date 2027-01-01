//! Functions of versions 3.1 and 3.2.

use super::es2::{direct, listed, matrix, put_whole_settings, uniform_numbers, whole_settings};
use super::es3::texts;
use super::{Args, Function, Gl, Run, Stop, function};
use crate::context::Context;
use crate::context::draw::Call;
use crate::gl;
use crate::glsl::types::Scalar;
use crate::pixels::convert::Outside;

fn done(r: Gl<()>) -> Gl<u64> {
    r.map(|()| 0)
}

fn count_of(a: &Args<'_>, i: usize) -> Gl<usize> {
    usize::try_from(a.i(i)).map_err(|_| Stop::Error(gl::INVALID_VALUE))
}

const NOTHING: Run = |_, _| Ok(0);

pub const FUNCTIONS: &[Function] = &[
    function("glDispatchCompute", "iii", 'v', |c, a| done(c.dispatch([a.u(0), a.u(1), a.u(2)]))),
    function("glDispatchComputeIndirect", "l", 'v', |c, a| done(c.dispatch_indirect(a.l(0)))),
    function("glDrawArraysIndirect", "ip", 'v', |c, a| done(c.draw_indirect(a, a.u(0), None, 1))),
    function("glDrawElementsIndirect", "iip", 'v', |c, a| done(c.draw_indirect(a, a.u(0), Some(a.u(1)), 2))),
    function("glFramebufferParameteri", "iii", 'v', |c, a| {
        done(c.framebuffer_parameter(a.u(0), a.u(1), Some(a.i(2))).map(drop))
    }),
    function("glGetFramebufferParameteriv", "iip", 'v', |c, a| {
        a.put(2, &[c.framebuffer_parameter(a.u(0), a.u(1), None)?])?;
        Ok(0)
    }),
    function("glGetProgramInterfaceiv", "iiip", 'v', |c, a| {
        a.put(3, &[c.interface_number(a.u(0), a.u(1), a.u(2))?])?;
        Ok(0)
    }),
    function("glGetProgramResourceIndex", "iip", 'i', |c, a| {
        c.resource_index(a.u(0), a.u(1), &a.text(2)?).map(u64::from)
    }),
    function("glGetProgramResourceName", "iiiipp", 'v', |c, a| {
        done(a.put_text(5, a.i(3), 4, &c.resource_name(a.u(0), a.u(1), a.u(2))?))
    }),
    function("glGetProgramResourceiv", "iiiipipp", 'v', |c, a| {
        let wanted = a.list::<u32>(4, count_of(a, 3)?)?;
        let list = c.resource_numbers(a.u(0), a.u(1), a.u(2), &wanted)?;
        let list = &list[..list.len().min(count_of(a, 5)?)];
        a.put_if(6, list.len() as i32)?;
        a.put(7, list)?;
        Ok(0)
    }),
    function("glGetProgramResourceLocation", "iip", 'i', |c, a| {
        c.resource_location(a.u(0), a.u(1), &a.text(2)?).map(|v| v as u32 as u64)
    }),
    function("glUseProgramStages", "iii", 'v', |c, a| done(c.use_stages(a.u(0), a.u(1), a.u(2)))),
    function("glActiveShaderProgram", "ii", 'v', |c, a| done(c.activate_program(a.u(0), a.u(1)))),
    function("glCreateShaderProgramv", "iip", 'i', |c, a| {
        c.create_shader_program(a.u(0), texts(a, 2, a.i(1))?.concat()).map(u64::from)
    }),
    function("glBindProgramPipeline", "i", 'v', |c, a| done(c.bind_pipeline(a.u(0)))),
    function("glDeleteProgramPipelines", "ip", 'v', |c, a| {
        c.delete_pipelines(&Context::deleted(a)?);
        Ok(0)
    }),
    function("glGenProgramPipelines", "ip", 'v', |c, a| Context::generate(a, &mut c.programs.pipelines)),
    function("glIsProgramPipeline", "i", 'i', |c, a| Ok(c.programs.pipelines.is_made(a.u(0)).into())),
    function("glGetProgramPipelineiv", "iip", 'v', |c, a| {
        a.put(2, &[c.pipeline_parameter(a.u(0), a.u(1))?])?;
        Ok(0)
    }),
    function("glProgramUniform1i", "iii", 'v', |c, a| direct::<1>(c, a, Some(a.u(0)), 1, Scalar::Int)),
    function("glProgramUniform2i", "iiii", 'v', |c, a| direct::<2>(c, a, Some(a.u(0)), 1, Scalar::Int)),
    function("glProgramUniform3i", "iiiii", 'v', |c, a| direct::<3>(c, a, Some(a.u(0)), 1, Scalar::Int)),
    function("glProgramUniform4i", "iiiiii", 'v', |c, a| direct::<4>(c, a, Some(a.u(0)), 1, Scalar::Int)),
    function("glProgramUniform1ui", "iii", 'v', |c, a| direct::<1>(c, a, Some(a.u(0)), 1, Scalar::Uint)),
    function("glProgramUniform2ui", "iiii", 'v', |c, a| direct::<2>(c, a, Some(a.u(0)), 1, Scalar::Uint)),
    function("glProgramUniform3ui", "iiiii", 'v', |c, a| direct::<3>(c, a, Some(a.u(0)), 1, Scalar::Uint)),
    function("glProgramUniform4ui", "iiiiii", 'v', |c, a| direct::<4>(c, a, Some(a.u(0)), 1, Scalar::Uint)),
    function("glProgramUniform1f", "iif", 'v', |c, a| direct::<1>(c, a, Some(a.u(0)), 1, Scalar::Float)),
    function("glProgramUniform2f", "iiff", 'v', |c, a| direct::<2>(c, a, Some(a.u(0)), 1, Scalar::Float)),
    function("glProgramUniform3f", "iifff", 'v', |c, a| direct::<3>(c, a, Some(a.u(0)), 1, Scalar::Float)),
    function("glProgramUniform4f", "iiffff", 'v', |c, a| direct::<4>(c, a, Some(a.u(0)), 1, Scalar::Float)),
    function("glProgramUniform1iv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Int, 1)),
    function("glProgramUniform2iv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Int, 2)),
    function("glProgramUniform3iv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Int, 3)),
    function("glProgramUniform4iv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Int, 4)),
    function("glProgramUniform1uiv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Uint, 1)),
    function("glProgramUniform2uiv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Uint, 2)),
    function("glProgramUniform3uiv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Uint, 3)),
    function("glProgramUniform4uiv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Uint, 4)),
    function("glProgramUniform1fv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Float, 1)),
    function("glProgramUniform2fv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Float, 2)),
    function("glProgramUniform3fv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Float, 3)),
    function("glProgramUniform4fv", "iiip", 'v', |c, a| listed(c, a, Some(a.u(0)), 1, Scalar::Float, 4)),
    function("glProgramUniformMatrix2fv", "iiiip", 'v', |c, a| matrix(c, a, Some(a.u(0)), 1, 2, 2)),
    function("glProgramUniformMatrix3fv", "iiiip", 'v', |c, a| matrix(c, a, Some(a.u(0)), 1, 3, 3)),
    function("glProgramUniformMatrix4fv", "iiiip", 'v', |c, a| matrix(c, a, Some(a.u(0)), 1, 4, 4)),
    function("glProgramUniformMatrix2x3fv", "iiiip", 'v', |c, a| matrix(c, a, Some(a.u(0)), 1, 2, 3)),
    function("glProgramUniformMatrix3x2fv", "iiiip", 'v', |c, a| matrix(c, a, Some(a.u(0)), 1, 3, 2)),
    function("glProgramUniformMatrix2x4fv", "iiiip", 'v', |c, a| matrix(c, a, Some(a.u(0)), 1, 2, 4)),
    function("glProgramUniformMatrix4x2fv", "iiiip", 'v', |c, a| matrix(c, a, Some(a.u(0)), 1, 4, 2)),
    function("glProgramUniformMatrix3x4fv", "iiiip", 'v', |c, a| matrix(c, a, Some(a.u(0)), 1, 3, 4)),
    function("glProgramUniformMatrix4x3fv", "iiiip", 'v', |c, a| matrix(c, a, Some(a.u(0)), 1, 4, 3)),
    function("glValidateProgramPipeline", "i", 'v', |c, a| done(c.validate_pipeline(a.u(0)))),
    function("glGetProgramPipelineInfoLog", "iipp", 'v', |c, a| {
        done(a.put_text(3, a.i(1), 2, &c.pipeline_log(a.u(0))?))
    }),
    function("glBindImageTexture", "iiiiiii", 'v', |c, a| {
        done(c.bind_image(a.u(0), a.u(1), a.i(2), a.b(3), a.i(4), a.u(5), a.u(6)))
    }),
    function("glGetBooleani_v", "iip", 'v', |c, a| {
        a.put(2, &c.get_indexed(a.u(0), a.u(1))?.bools())?;
        Ok(0)
    }),
    function("glMemoryBarrier", "i", 'v', |c, a| done(c.memory_barrier(a.u(0), false))),
    function("glMemoryBarrierByRegion", "i", 'v', |c, a| done(c.memory_barrier(a.u(0), true))),
    function("glTexStorage2DMultisample", "iiiiii", 'v', |c, a| {
        if a.u(0) != gl::TEXTURE_2D_MULTISAMPLE {
            return Err(gl::INVALID_ENUM.into());
        }
        done(c.texture_storage(a.u(0), 1, a.u(2), [a.i(3), a.i(4), 1], a.i(1), a.b(5)))
    }),
    function("glGetMultisamplefv", "iip", 'v', |_, a| {
        if a.u(0) != gl::SAMPLE_POSITION {
            return Err(gl::INVALID_ENUM.into());
        }
        let place =
            crate::limits::SAMPLE_PLACES.get(a.u(1) as usize).ok_or(Stop::Error(gl::INVALID_VALUE))?;
        a.put(2, place)?;
        Ok(0)
    }),
    function("glSampleMaski", "ii", 'v', |c, a| done(c.set_sample_mask(a.u(0), a.u(1)))),
    function("glGetTexLevelParameteriv", "iiip", 'v', |c, a| {
        a.put(3, &[c.texture_level_parameter(a.u(0), a.i(1), a.u(2))?])?;
        Ok(0)
    }),
    function("glGetTexLevelParameterfv", "iiip", 'v', |c, a| {
        a.put(3, &[c.texture_level_parameter(a.u(0), a.i(1), a.u(2))? as f32])?;
        Ok(0)
    }),
    function("glBindVertexBuffer", "iili", 'v', |c, a| {
        done(c.bind_vertex_buffer(a.u(0), a.u(1), a.l(2), a.i(3)))
    }),
    function("glVertexAttribFormat", "iiiii", 'v', |c, a| {
        done(c.attribute_format(a.u(0), a.i(1), a.u(2), a.b(3), false, a.u(4)))
    }),
    function("glVertexAttribIFormat", "iiii", 'v', |c, a| {
        done(c.attribute_format(a.u(0), a.i(1), a.u(2), false, true, a.u(3)))
    }),
    function("glVertexAttribBinding", "ii", 'v', |c, a| done(c.attribute_binding(a.u(0), a.u(1)))),
    function("glVertexBindingDivisor", "ii", 'v', |c, a| done(c.binding_divisor(a.u(0), a.u(1)))),
    // Version 3.2.
    function("glBlendBarrier", "", 'v', NOTHING),
    function("glCopyImageSubData", "iiiiiiiiiiiiiii", 'v', |c, a| done(c.copy_image(a))),
    function("glDebugMessageControl", "iiiipi", 'v', |c, a| done(c.control_messages(a))),
    function("glDebugMessageInsert", "iiiiip", 'v', |c, a| done(c.insert_message(a))),
    function("glDebugMessageCallback", "pp", 'v', |c, a| {
        c.messages.callback = (a.address(0), a.address(1));
        Ok(0)
    }),
    function("glGetDebugMessageLog", "iipppppp", 'i', |c, a| c.read_messages(a)),
    function("glPushDebugGroup", "iiip", 'v', |c, a| done(c.push_group(a))),
    function("glPopDebugGroup", "", 'v', |c, _| done(c.pop_group())),
    function("glObjectLabel", "iiip", 'v', |c, a| done(c.label_object(a.u(0), a, a.i(2)))),
    function("glGetObjectLabel", "iiipp", 'v', |c, a| done(c.object_label(a.u(0), a))),
    function("glObjectPtrLabel", "pip", 'v', |c, a| done(c.label_sync(a))),
    function("glGetObjectPtrLabel", "pipp", 'v', |c, a| done(c.sync_label(a))),
    // Notes for tools that nobody uses here, and nothing depends on them.
    function("glInsertEventMarker", "ip", 'v', NOTHING),
    function("glPushGroupMarker", "ip", 'v', NOTHING),
    function("glPopGroupMarker", "", 'v', NOTHING),
    function("glEnablei", "ii", 'v', |c, a| done(c.switch_indexed(a.u(0), a.u(1), true))),
    function("glDisablei", "ii", 'v', |c, a| done(c.switch_indexed(a.u(0), a.u(1), false))),
    function("glBlendEquationi", "ii", 'v', |c, a| done(c.whole_blend_equation(Some(a.u(0)), a.u(1)))),
    function("glBlendEquationSeparatei", "iii", 'v', |c, a| {
        done(c.blend_equation(Some(a.u(0)), a.u(1), a.u(2)))
    }),
    function("glBlendFunci", "iii", 'v', |c, a| {
        done(c.blend_function(Some(a.u(0)), [a.u(1), a.u(2), a.u(1), a.u(2)]))
    }),
    function("glBlendFuncSeparatei", "iiiii", 'v', |c, a| {
        done(c.blend_function(Some(a.u(0)), [a.u(1), a.u(2), a.u(3), a.u(4)]))
    }),
    function("glColorMaski", "iiiii", 'v', |c, a| {
        done(c.color_mask(Some(a.u(0)), [a.b(1), a.b(2), a.b(3), a.b(4)]))
    }),
    function("glIsEnabledi", "ii", 'i', |c, a| c.is_enabled_indexed(a.u(0), a.u(1)).map(u64::from)),
    function("glDrawElementsBaseVertex", "iiipi", 'v', |c, a| {
        let indices = Some((a.u(2), 3));
        done(c.draw(a, Call { mode: a.u(0), first: 0, count: a.i(1), indices, base: a.i(4), instances: 1 }))
    }),
    function("glDrawRangeElementsBaseVertex", "iiiiipi", 'v', |c, a| {
        if a.u(2) < a.u(1) {
            return Err(gl::INVALID_VALUE.into());
        }
        let indices = Some((a.u(4), 5));
        done(c.draw(a, Call { mode: a.u(0), first: 0, count: a.i(3), indices, base: a.i(6), instances: 1 }))
    }),
    function("glDrawElementsInstancedBaseVertex", "iiipii", 'v', |c, a| {
        let indices = Some((a.u(2), 3));
        let call = Call { mode: a.u(0), first: 0, count: a.i(1), indices, base: a.i(5), instances: a.i(4) };
        done(c.draw(a, call))
    }),
    function("glFramebufferTexture", "iiii", 'v', |c, a| {
        done(c.framebuffer_layer(a.u(0), a.u(1), a.u(2), a.i(3), None))
    }),
    function("glPrimitiveBoundingBox", "ffffffff", 'v', |c, a| {
        c.state.bounding_box = std::array::from_fn(|i| a.f(i));
        Ok(0)
    }),
    function("glGetGraphicsResetStatus", "", 'i', |c, _| Ok(c.reset_status().into())),
    function("glReadnPixels", "iiiiiiip", 'v', |c, a| {
        let (area, o) = ([a.i(0), a.i(1), a.i(2), a.i(3)], Outside { format: a.u(4), ty: a.u(5) });
        done(c.read_pixels(a, 7, area, o, Some(a.i(6))))
    }),
    function("glGetnUniformfv", "iiip", 'v', |c, a| limited(c, a, true)),
    function("glGetnUniformiv", "iiip", 'v', |c, a| limited(c, a, false)),
    function("glGetnUniformuiv", "iiip", 'v', |c, a| limited(c, a, false)),
    function("glMinSampleShading", "f", 'v', |c, a| {
        c.set_sample_shading(a.f(0));
        Ok(0)
    }),
    function("glPatchParameteri", "ii", 'v', |c, a| {
        if a.u(0) != gl::PATCH_VERTICES {
            return Err(gl::INVALID_ENUM.into());
        }
        if !(1..=crate::limits::PATCH_VERTICES as i32).contains(&a.i(1)) {
            return Err(gl::INVALID_VALUE.into());
        }
        c.state.patch_vertices = a.u(1);
        Ok(0)
    }),
    function("glTexParameterIiv", "iip", 'v', |c, a| {
        done(c.texture_parameter(a.u(0), a.u(1), &whole_settings(a, a.u(1), 2)?))
    }),
    function("glTexParameterIuiv", "iip", 'v', |c, a| {
        done(c.texture_parameter(a.u(0), a.u(1), &whole_settings(a, a.u(1), 2)?))
    }),
    function("glGetTexParameterIiv", "iip", 'v', |c, a| {
        put_whole_settings(a, 2, &c.get_texture_parameter(a.u(0), a.u(1))?)
    }),
    function("glGetTexParameterIuiv", "iip", 'v', |c, a| {
        put_whole_settings(a, 2, &c.get_texture_parameter(a.u(0), a.u(1))?)
    }),
    function("glSamplerParameterIiv", "iip", 'v', |c, a| {
        done(c.sampler_parameter(a.u(0), a.u(1), &whole_settings(a, a.u(1), 2)?))
    }),
    function("glSamplerParameterIuiv", "iip", 'v', |c, a| {
        done(c.sampler_parameter(a.u(0), a.u(1), &whole_settings(a, a.u(1), 2)?))
    }),
    function("glGetSamplerParameterIiv", "iip", 'v', |c, a| {
        put_whole_settings(a, 2, &c.get_sampler_parameter(a.u(0), a.u(1))?)
    }),
    function("glGetSamplerParameterIuiv", "iip", 'v', |c, a| {
        put_whole_settings(a, 2, &c.get_sampler_parameter(a.u(0), a.u(1))?)
    }),
    function("glTexBuffer", "iii", 'v', |c, a| {
        if a.u(0) != gl::TEXTURE_BUFFER {
            return Err(gl::INVALID_ENUM.into());
        }
        done(c.texture_buffer(a.u(1), a.u(2), None))
    }),
    function("glTexBufferRange", "iiill", 'v', |c, a| {
        if a.u(0) != gl::TEXTURE_BUFFER {
            return Err(gl::INVALID_ENUM.into());
        }
        done(c.texture_buffer(a.u(1), a.u(2), Some((a.l(3), a.l(4)))))
    }),
    function("glTexStorage3DMultisample", "iiiiiii", 'v', |c, a| {
        if a.u(0) != gl::TEXTURE_2D_MULTISAMPLE_ARRAY {
            return Err(gl::INVALID_ENUM.into());
        }
        done(c.texture_storage(a.u(0), 1, a.u(2), [a.i(3), a.i(4), a.i(5)], a.i(1), a.b(6)))
    }),
];

/// `glGetnUniform...`: argument 2 is the size of the memory.
fn limited(c: &mut Context, a: &Args<'_>, float: bool) -> Gl<u64> {
    let words = uniform_numbers(c, a, float)?;
    if (a.i(2).max(0) as usize) < words.len() * 4 {
        return Err(gl::INVALID_OPERATION.into());
    }
    a.put(3, &words)?;
    Ok(0)
}
