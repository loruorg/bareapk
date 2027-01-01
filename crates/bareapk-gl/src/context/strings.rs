//! `glGetString`.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use super::{Context, fail};
use crate::api::{Gl, Lent, Memory, Stop};
use crate::gl;

/// Texts with a zero at their end, whose places never change. Java and machine code can ask for the same one in one context, and
/// an address for Java is of no use to code with 32 bits. So there is one text for each size of an address.
#[derive(Default)]
pub struct Strings(HashMap<(String, usize), Text>);

enum Text {
    Own(Box<[u8]>),
    Lent(Box<dyn Lent>),
}

impl Strings {
    /// The address of a text for machine code.
    pub fn address(&mut self, text: String, memory: &dyn Memory) -> Gl<u64> {
        let text = match self.0.entry((text, memory.word())) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(place) => {
                let bytes = [place.key().0.as_bytes(), &[0]].concat();
                let lent = memory.lend(&bytes)?;
                place.insert(lent.map_or_else(|| Text::Own(bytes.into()), Text::Lent))
            }
        };
        Ok(match text {
            Text::Own(bytes) => bytes.as_ptr() as u64,
            Text::Lent(lent) => lent.address(),
        })
    }
}

/// Extensions of all contexts from version 2.0 on.
const EXTENSIONS: &[&str] = &[
    "GL_OES_EGL_image",
    "GL_OES_EGL_image_external",
    "GL_OES_EGL_sync",
    "GL_OES_compressed_ETC1_RGB8_texture",
    "GL_OES_depth24",
    "GL_OES_depth32",
    "GL_OES_depth_texture",
    "GL_OES_element_index_uint",
    "GL_OES_fbo_render_mipmap",
    "GL_OES_packed_depth_stencil",
    "GL_OES_rgb8_rgba8",
    "GL_OES_standard_derivatives",
    "GL_OES_surfaceless_context",
    "GL_OES_texture_float",
    "GL_OES_texture_half_float",
    "GL_OES_texture_half_float_linear",
    "GL_OES_texture_npot",
    "GL_OES_vertex_array_object",
    "GL_OES_vertex_half_float",
    "GL_OES_get_program_binary",
    "GL_OES_mapbuffer",
    "GL_EXT_blend_minmax",
    "GL_EXT_color_buffer_half_float",
    "GL_EXT_discard_framebuffer",
    "GL_EXT_draw_buffers",
    "GL_EXT_frag_depth",
    "GL_EXT_map_buffer_range",
    "GL_EXT_occlusion_query_boolean",
    "GL_EXT_read_format_bgra",
    "GL_EXT_robustness",
    "GL_EXT_sRGB",
    "GL_EXT_shader_texture_lod",
    "GL_EXT_shadow_samplers",
    "GL_EXT_texture_compression_dxt1",
    "GL_EXT_texture_compression_s3tc",
    "GL_EXT_texture_filter_anisotropic",
    "GL_EXT_texture_format_BGRA8888",
    "GL_EXT_texture_rg",
    "GL_EXT_texture_sRGB_decode",
    "GL_EXT_texture_storage",
    "GL_EXT_unpack_subimage",
    "GL_EXT_debug_marker",
    "GL_ANGLE_instanced_arrays",
    "GL_EXT_instanced_arrays",
    "GL_KHR_texture_compression_astc_ldr",
];

const EXTENSIONS_30: &[&str] = &[
    "GL_OES_EGL_image_external_essl3",
    "GL_EXT_color_buffer_float",
    "GL_KHR_debug",
    "GL_EXT_copy_image",
    "GL_EXT_texture_shadow_lod",
];

/// Parts of version 3.2 under the names that they had before it. Programs ask for these names in every version.
const EXTENSIONS_32: &[&str] = &[
    "GL_ANDROID_extension_pack_es31a",
    "GL_KHR_blend_equation_advanced",
    "GL_EXT_draw_buffers_indexed",
    "GL_EXT_draw_elements_base_vertex",
    "GL_EXT_geometry_point_size",
    "GL_EXT_geometry_shader",
    "GL_EXT_gpu_shader5",
    "GL_EXT_primitive_bounding_box",
    "GL_EXT_shader_io_blocks",
    "GL_EXT_tessellation_point_size",
    "GL_EXT_tessellation_shader",
    "GL_EXT_texture_border_clamp",
    "GL_EXT_texture_buffer",
    "GL_EXT_texture_cube_map_array",
    "GL_OES_draw_buffers_indexed",
    "GL_OES_draw_elements_base_vertex",
    "GL_OES_geometry_point_size",
    "GL_OES_geometry_shader",
    "GL_OES_gpu_shader5",
    "GL_OES_primitive_bounding_box",
    "GL_OES_sample_shading",
    "GL_OES_sample_variables",
    "GL_OES_shader_image_atomic",
    "GL_OES_shader_io_blocks",
    "GL_OES_shader_multisample_interpolation",
    "GL_OES_tessellation_point_size",
    "GL_OES_tessellation_shader",
    "GL_OES_texture_border_clamp",
    "GL_OES_texture_buffer",
    "GL_OES_texture_cube_map_array",
    "GL_OES_texture_stencil8",
    "GL_OES_texture_storage_multisample_2d_array",
];

const EXTENSIONS_ES1: &[&str] = &[
    "GL_OES_EGL_image",
    "GL_OES_EGL_image_external",
    "GL_OES_blend_equation_separate",
    "GL_OES_blend_func_separate",
    "GL_OES_blend_subtract",
    "GL_OES_byte_coordinates",
    "GL_OES_compressed_ETC1_RGB8_texture",
    "GL_OES_draw_texture",
    "GL_OES_element_index_uint",
    "GL_OES_fixed_point",
    "GL_OES_framebuffer_object",
    "GL_OES_packed_depth_stencil",
    "GL_OES_point_size_array",
    "GL_OES_point_sprite",
    "GL_OES_rgb8_rgba8",
    "GL_OES_single_precision",
    "GL_OES_stencil_wrap",
    "GL_OES_texture_mirrored_repeat",
    "GL_OES_texture_npot",
    "GL_OES_vertex_array_object",
    "GL_EXT_texture_filter_anisotropic",
    "GL_EXT_texture_format_BGRA8888",
];

impl Context {
    pub fn extensions(&self) -> Vec<&'static str> {
        if self.version < 20 {
            return EXTENSIONS_ES1.to_vec();
        }
        let more = if self.version >= 30 { EXTENSIONS_30 } else { &[] };
        let latest = if self.version >= 32 { EXTENSIONS_32 } else { &[] };
        EXTENSIONS.iter().chain(more).chain(latest).copied().collect()
    }

    pub(crate) fn text(&self, what: u32) -> Gl<String> {
        Ok(match what {
            gl::VENDOR => "BareAPK".into(),
            gl::RENDERER => self.device.name(),
            gl::VERSION if self.version < 20 => "OpenGL ES-CM 1.1 BareAPK".into(),
            gl::VERSION => format!("OpenGL ES {}.{} BareAPK", self.version / 10, self.version % 10),
            gl::SHADING_LANGUAGE_VERSION if self.version >= 30 => {
                format!("OpenGL ES GLSL ES {}.{}0", self.version / 10, self.version % 10)
            }
            gl::SHADING_LANGUAGE_VERSION if self.version >= 20 => "OpenGL ES GLSL ES 1.00".into(),
            gl::EXTENSIONS => self.extensions().join(" "),
            _ => return fail(gl::INVALID_ENUM),
        })
    }

    pub(crate) fn text_at(&self, what: u32, index: u32) -> Gl<String> {
        if what != gl::EXTENSIONS {
            return fail(gl::INVALID_ENUM);
        }
        self.extensions().get(index as usize).map(|e| (*e).to_owned()).ok_or(Stop::Error(gl::INVALID_VALUE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory of Java, which sees all of this program, or of code with 32 bits.
    struct Seen {
        is_wide: bool,
    }

    struct Window;

    const PLACE: u64 = 0x1000;

    impl Lent for Window {
        fn address(&self) -> u64 {
            PLACE
        }

        fn read(&self) -> Option<Vec<u8>> {
            None
        }
    }

    impl Memory for Seen {
        fn read(&self, _: u64, _: usize) -> Option<&[u8]> {
            None
        }

        fn write(&self, _: u64, _: &[u8]) -> Option<()> {
            None
        }

        fn text(&self, _: u64) -> Option<Vec<u8>> {
            None
        }

        fn word(&self) -> usize {
            if self.is_wide { 8 } else { 4 }
        }

        fn lend(&self, _: &[u8]) -> Gl<Option<Box<dyn Lent>>> {
            Ok(if self.is_wide { None } else { Some(Box::new(Window)) })
        }
    }

    #[test]
    fn code_with_32_bits_gets_its_own_text_after_java() {
        let (mut texts, java, code) = (Strings::default(), Seen { is_wide: true }, Seen { is_wide: false });
        let first = texts.address("a card".into(), &java).unwrap();
        assert_ne!(first, PLACE);
        assert_eq!(texts.address("a card".into(), &code), Ok(PLACE));
        assert_eq!(texts.address("a card".into(), &java), Ok(first));
    }
}
