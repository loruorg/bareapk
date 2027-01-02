//! The extensions that we can do.

/// Extensions of all contexts from version 2.0 on.
pub const EXTENSIONS: &[&str] = &[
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

pub const EXTENSIONS_30: &[&str] = &[
    "GL_OES_EGL_image_external_essl3",
    "GL_EXT_color_buffer_float",
    "GL_KHR_debug",
    "GL_EXT_copy_image",
    "GL_EXT_texture_shadow_lod",
];

/// Parts of version 3.2 under the names that they had before it. Programs ask for these names in every version.
pub const EXTENSIONS_32: &[&str] = &[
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

/// What works too and what only a phone shows that has it, because engines go other ways with some of these names.
pub const MORE: &[&str] = &[
    "GL_AMD_compressed_ATC_texture",
    "GL_ANGLE_depth_texture",
    "GL_ANGLE_framebuffer_blit",
    "GL_ANGLE_framebuffer_multisample",
    "GL_ANGLE_texture_compression_dxt3",
    "GL_ANGLE_texture_compression_dxt5",
    "GL_ARM_rgba8",
    "GL_ARM_shader_framebuffer_fetch",
    "GL_EXT_conservative_depth",
    "GL_EXT_debug_label",
    "GL_EXT_disjoint_timer_query",
    "GL_EXT_float_blend",
    "GL_EXT_multisampled_render_to_texture",
    "GL_EXT_multisampled_render_to_texture2",
    "GL_EXT_polygon_offset_clamp",
    "GL_EXT_pvrtc_sRGB",
    "GL_EXT_sRGB_write_control",
    "GL_EXT_separate_shader_objects",
    "GL_EXT_shader_framebuffer_fetch",
    "GL_EXT_shader_framebuffer_fetch_non_coherent",
    "GL_EXT_shader_non_constant_global_initializers",
    "GL_EXT_texture_compression_s3tc_srgb",
    "GL_EXT_texture_type_2_10_10_10_REV",
    "GL_IMG_multisampled_render_to_texture",
    "GL_IMG_read_format",
    "GL_IMG_texture_compression_pvrtc",
    "GL_IMG_texture_format_BGRA8888",
    "GL_IMG_texture_npot",
    "GL_KHR_blend_equation_advanced_coherent",
    "GL_KHR_no_error",
    "GL_KHR_parallel_shader_compile",
    "GL_KHR_robust_buffer_access_behavior",
    "GL_KHR_robustness",
    "GL_NV_framebuffer_blit",
    "GL_NV_pack_subimage",
    "GL_NV_pixel_buffer_object",
    "GL_OES_compressed_EAC_R11_signed_texture",
    "GL_OES_compressed_EAC_R11_unsigned_texture",
    "GL_OES_compressed_EAC_RG11_signed_texture",
    "GL_OES_compressed_EAC_RG11_unsigned_texture",
    "GL_OES_compressed_ETC2_RGB8_texture",
    "GL_OES_compressed_ETC2_RGBA8_texture",
    "GL_OES_compressed_ETC2_punchthroughA_RGBA8_texture",
    "GL_OES_compressed_ETC2_punchthroughA_sRGB8_alpha_texture",
    "GL_OES_compressed_ETC2_sRGB8_alpha8_texture",
    "GL_OES_compressed_ETC2_sRGB8_texture",
    "GL_OES_copy_image",
    "GL_OES_depth_texture_cube_map",
    "GL_OES_framebuffer_object",
    "GL_OES_required_internalformat",
    "GL_OES_texture_3D",
    "GL_OES_texture_float_linear",
    "GL_QCOM_shader_framebuffer_fetch_noncoherent",
    "GL_QCOM_tiled_rendering",
];

pub const EXTENSIONS_ES1: &[&str] = &[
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

/// What `eglQueryString` names for a display.
pub const EGL: &str = "EGL_KHR_image EGL_KHR_image_base EGL_KHR_image_pixmap EGL_KHR_gl_texture_2D_image \
    EGL_KHR_gl_texture_cubemap_image \
    EGL_KHR_gl_renderbuffer_image EGL_KHR_fence_sync EGL_KHR_wait_sync EGL_KHR_create_context \
    EGL_KHR_config_attribs EGL_KHR_surfaceless_context EGL_KHR_no_config_context \
    EGL_KHR_swap_buffers_with_damage EGL_KHR_get_all_proc_addresses EGL_EXT_create_context_robustness \
    EGL_EXT_buffer_age EGL_KHR_partial_update EGL_IMG_context_priority EGL_ANDROID_image_native_buffer \
    EGL_ANDROID_get_native_client_buffer EGL_ANDROID_presentation_time EGL_ANDROID_recordable";

/// What a display can do besides that, see [`MORE`].
pub const MORE_EGL: &[&str] = &[
    "EGL_ANDROID_get_frame_timestamps",
    "EGL_EXT_surface_CTA861_3_metadata",
    "EGL_EXT_surface_SMPTE2086_metadata",
    "EGL_KHR_create_context_no_error",
    "EGL_KHR_reusable_sync",
    "EGL_NV_context_priority_realtime",
];

/// The extensions of contexts with a version from 2.0 on.
pub fn gl(version: u32) -> impl Iterator<Item = &'static &'static str> {
    let more = if version >= 30 { EXTENSIONS_30 } else { &[] };
    let latest = if version >= 32 { EXTENSIONS_32 } else { &[] };
    EXTENSIONS.iter().chain(more).chain(latest)
}

/// Whether an extension of OpenGL works.
pub fn can(name: &str) -> bool {
    gl(32).chain(EXTENSIONS_ES1).chain(MORE).any(|own| *own == name)
}

pub fn can_egl(name: &str) -> bool {
    EGL.split_whitespace().chain(MORE_EGL.iter().copied()).any(|own| own == name)
}
