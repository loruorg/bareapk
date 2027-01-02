//! Functions of extensions that no version has taken over.

use super::{Args, Function, Gl, Run, Stop, function};
use crate::gl;

const NOTHING: Run = |_, _| Ok(0);

/// The words that names of objects have in `GL_EXT_debug_label`, and those of version 3.2.
const OBJECTS: [(u32, u32); 6] = [
    (gl::BUFFER_OBJECT_EXT, gl::BUFFER),
    (gl::SHADER_OBJECT_EXT, gl::SHADER),
    (gl::PROGRAM_OBJECT_EXT, gl::PROGRAM),
    (gl::QUERY_OBJECT_EXT, gl::QUERY),
    (gl::PROGRAM_PIPELINE_OBJECT_EXT, gl::PROGRAM_PIPELINE),
    (gl::VERTEX_ARRAY_OBJECT_EXT, gl::VERTEX_ARRAY),
];

fn kind_of_object(a: &Args<'_>) -> u32 {
    let word = a.u(0);
    OBJECTS.iter().find(|(old, _)| *old == word).map_or(word, |(_, new)| *new)
}

pub const FUNCTIONS: &[Function] = &[
    // `GL_KHR_parallel_shader_compile`. A question about a program waits until it is ready, so it always is.
    function("glMaxShaderCompilerThreads", "i", 'v', NOTHING),
    // A draw that reads the colors of its target always sees those of the draws before it.
    function("glFramebufferFetchBarrier", "", 'v', NOTHING),
    function("glFramebufferFetchBarrierQCOM", "", 'v', NOTHING),
    // `GL_QCOM_tiled_rendering`. The pictures stay whole without these hints.
    function("glStartTilingQCOM", "iiiii", 'v', NOTHING),
    function("glEndTilingQCOM", "i", 'v', NOTHING),
    // `GL_OES_texture_3D`: one layer. Later versions have a function for all kinds of layers.
    function("glFramebufferTexture3D", "iiiiii", 'v', |c, a| {
        if a.u(3) != 0 && a.u(2) != gl::TEXTURE_3D {
            return Err(Stop::Error(gl::INVALID_ENUM));
        }
        c.framebuffer_layer(a.u(0), a.u(1), a.u(3), a.i(4), Some(a.i(5))).map(|()| 0)
    }),
    // `GL_EXT_multisampled_render_to_texture`, and the same with another name.
    function("glFramebufferTexture2DMultisample", "iiiiii", 'v', |c, a| {
        c.framebuffer_texture_samples(a.u(0), a.u(1), a.u(2), a.u(3), a.i(4), a.i(5)).map(|()| 0)
    }),
    function("glFramebufferTexture2DMultisampleIMG", "iiiiii", 'v', |c, a| {
        c.framebuffer_texture_samples(a.u(0), a.u(1), a.u(2), a.u(3), a.i(4), a.i(5)).map(|()| 0)
    }),
    function("glRenderbufferStorageMultisampleIMG", "iiiii", 'v', |c, a| {
        c.renderbuffer_storage(a.u(0), a.i(1), a.u(2), [a.i(3), a.i(4)]).map(|()| 0)
    }),
    function("glPolygonOffsetClamp", "fff", 'v', |c, a| {
        c.polygon_offset(a.f(0), a.f(1), a.f(2));
        Ok(0)
    }),
    // `GL_EXT_debug_label`. A length of 0 means that the text has its own end.
    function("glLabelObject", "iiip", 'v', |c, a| {
        let length = if a.i(2) == 0 { -1 } else { a.i(2) };
        c.label_object(kind_of_object(a), a, length).map(|()| 0)
    }),
    function("glGetObjectLabelEXT", "iiipp", 'v', |c, a| c.object_label(kind_of_object(a), a).map(|()| 0)),
    // `GL_EXT_disjoint_timer_query`
    function("glQueryCounter", "ii", 'v', |c, a| {
        if a.u(1) != gl::TIMESTAMP_EXT {
            return Err(Stop::Error(gl::INVALID_ENUM));
        }
        c.note_time(a.u(0)).map(|()| 0)
    }),
    function("glGetQueryObjectiv", "iip", 'v', |c, a| {
        let value = c.query_number(a.u(0), a.u(1))?;
        put(a, value.min(i32::MAX as u64) as i32)
    }),
    function("glGetQueryObjectui64v", "iip", 'v', |c, a| {
        let value = c.query_number(a.u(0), a.u(1))?;
        put(a, value)
    }),
    function("glGetQueryObjecti64v", "iip", 'v', |c, a| {
        let value = c.query_number(a.u(0), a.u(1))?;
        put(a, value)
    }),
];

fn put<T: bytemuck::Pod>(a: &Args<'_>, value: T) -> Gl<u64> {
    a.put(2, &[value])?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::super::find;
    use crate::names::known;

    /// The functions that an extension brings. Those without functions are not here.
    const BROUGHT: &[(&str, &str)] = &[
        ("GL_ANGLE_framebuffer_blit", "glBlitFramebufferANGLE"),
        ("GL_ANGLE_framebuffer_multisample", "glRenderbufferStorageMultisampleANGLE"),
        (
            "GL_ANGLE_instanced_arrays",
            "glVertexAttribDivisorANGLE glDrawArraysInstancedANGLE glDrawElementsInstancedANGLE",
        ),
        ("GL_EXT_copy_image", "glCopyImageSubDataEXT"),
        ("GL_EXT_debug_label", "glLabelObjectEXT glGetObjectLabelEXT"),
        ("GL_EXT_debug_marker", "glInsertEventMarkerEXT glPushGroupMarkerEXT glPopGroupMarkerEXT"),
        ("GL_EXT_discard_framebuffer", "glDiscardFramebufferEXT"),
        (
            "GL_EXT_disjoint_timer_query",
            "glGenQueriesEXT glDeleteQueriesEXT glIsQueryEXT glBeginQueryEXT glEndQueryEXT glQueryCounterEXT glGetQueryivEXT \
             glGetQueryObjectivEXT glGetQueryObjectuivEXT glGetQueryObjecti64vEXT glGetQueryObjectui64vEXT glGetInteger64vEXT",
        ),
        ("GL_EXT_draw_buffers", "glDrawBuffersEXT"),
        (
            "GL_EXT_draw_buffers_indexed",
            "glEnableiEXT glDisableiEXT glBlendEquationiEXT glBlendEquationSeparateiEXT glBlendFunciEXT glBlendFuncSeparateiEXT \
             glColorMaskiEXT glIsEnablediEXT",
        ),
        (
            "GL_EXT_draw_elements_base_vertex",
            "glDrawElementsBaseVertexEXT glDrawRangeElementsBaseVertexEXT glDrawElementsInstancedBaseVertexEXT",
        ),
        ("GL_EXT_geometry_shader", "glFramebufferTextureEXT"),
        (
            "GL_EXT_instanced_arrays",
            "glVertexAttribDivisorEXT glDrawArraysInstancedEXT glDrawElementsInstancedEXT",
        ),
        ("GL_EXT_polygon_offset_clamp", "glPolygonOffsetClampEXT"),
        ("GL_EXT_map_buffer_range", "glMapBufferRangeEXT glFlushMappedBufferRangeEXT"),
        (
            "GL_EXT_multisampled_render_to_texture",
            "glRenderbufferStorageMultisampleEXT glFramebufferTexture2DMultisampleEXT",
        ),
        (
            "GL_EXT_occlusion_query_boolean",
            "glGenQueriesEXT glDeleteQueriesEXT glIsQueryEXT glBeginQueryEXT glEndQueryEXT glGetQueryivEXT glGetQueryObjectuivEXT",
        ),
        ("GL_EXT_primitive_bounding_box", "glPrimitiveBoundingBoxEXT"),
        (
            "GL_EXT_robustness",
            "glGetGraphicsResetStatusEXT glReadnPixelsEXT glGetnUniformfvEXT glGetnUniformivEXT",
        ),
        (
            "GL_EXT_separate_shader_objects",
            "glActiveShaderProgramEXT glBindProgramPipelineEXT glCreateShaderProgramvEXT glDeleteProgramPipelinesEXT \
             glGenProgramPipelinesEXT glGetProgramPipelineInfoLogEXT glGetProgramPipelineivEXT glIsProgramPipelineEXT \
             glProgramParameteriEXT glProgramUniform1iEXT glProgramUniform4fvEXT glProgramUniformMatrix4fvEXT \
             glUseProgramStagesEXT glValidateProgramPipelineEXT",
        ),
        ("GL_EXT_shader_framebuffer_fetch_non_coherent", "glFramebufferFetchBarrierEXT"),
        ("GL_EXT_tessellation_shader", "glPatchParameteriEXT"),
        (
            "GL_EXT_texture_border_clamp",
            "glTexParameterIivEXT glTexParameterIuivEXT glGetTexParameterIivEXT glGetTexParameterIuivEXT glSamplerParameterIivEXT \
             glSamplerParameterIuivEXT glGetSamplerParameterIivEXT glGetSamplerParameterIuivEXT",
        ),
        ("GL_EXT_texture_buffer", "glTexBufferEXT glTexBufferRangeEXT"),
        ("GL_EXT_texture_storage", "glTexStorage2DEXT glTexStorage3DEXT"),
        (
            "GL_IMG_multisampled_render_to_texture",
            "glRenderbufferStorageMultisampleIMG glFramebufferTexture2DMultisampleIMG",
        ),
        ("GL_KHR_blend_equation_advanced", "glBlendBarrierKHR"),
        (
            "GL_KHR_debug",
            "glDebugMessageControlKHR glDebugMessageInsertKHR glDebugMessageCallbackKHR glGetDebugMessageLogKHR glPushDebugGroupKHR \
             glPopDebugGroupKHR glObjectLabelKHR glGetObjectLabelKHR glObjectPtrLabelKHR glGetObjectPtrLabelKHR glGetPointervKHR",
        ),
        ("GL_KHR_parallel_shader_compile", "glMaxShaderCompilerThreadsKHR"),
        (
            "GL_KHR_robustness",
            "glGetGraphicsResetStatusKHR glReadnPixelsKHR glGetnUniformfvKHR glGetnUniformivKHR glGetnUniformuivKHR",
        ),
        ("GL_NV_framebuffer_blit", "glBlitFramebufferNV"),
        ("GL_OES_EGL_image", "glEGLImageTargetTexture2DOES glEGLImageTargetRenderbufferStorageOES"),
        ("GL_OES_copy_image", "glCopyImageSubDataOES"),
        (
            "GL_OES_draw_buffers_indexed",
            "glEnableiOES glDisableiOES glBlendFunciOES glColorMaskiOES glIsEnablediOES",
        ),
        ("GL_OES_get_program_binary", "glGetProgramBinaryOES glProgramBinaryOES"),
        ("GL_OES_mapbuffer", "glMapBufferOES glUnmapBufferOES glGetBufferPointervOES"),
        ("GL_OES_sample_shading", "glMinSampleShadingOES"),
        (
            "GL_OES_texture_3D",
            "glTexImage3DOES glTexSubImage3DOES glCopyTexSubImage3DOES glCompressedTexImage3DOES glCompressedTexSubImage3DOES \
             glFramebufferTexture3DOES",
        ),
        ("GL_OES_texture_storage_multisample_2d_array", "glTexStorage3DMultisampleOES"),
        (
            "GL_OES_vertex_array_object",
            "glBindVertexArrayOES glDeleteVertexArraysOES glGenVertexArraysOES glIsVertexArrayOES",
        ),
        ("GL_QCOM_shader_framebuffer_fetch_noncoherent", "glFramebufferFetchBarrierQCOM"),
        ("GL_QCOM_tiled_rendering", "glStartTilingQCOM glEndTilingQCOM"),
    ];

    #[test]
    fn an_extension_brings_its_functions() {
        for (extension, functions) in BROUGHT {
            assert!(known::can(extension), "{extension} is in no list");
            for name in functions.split_whitespace() {
                assert!(find(name).is_some(), "{extension} lacks {name}");
            }
        }
    }
}
