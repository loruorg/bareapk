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
