//! What a program may use at most. Both back ends hold these numbers, so an app sees the same device on every computer.

pub mod table;

pub const VERTEX_ATTRIBS: usize = 16;
pub const VERTEX_ATTRIB_STRIDE: usize = 2048;
pub const VERTEX_UNIFORM_VECTORS: usize = 1024;
pub const FRAGMENT_UNIFORM_VECTORS: usize = 1024;
pub const VARYING_VECTORS: usize = 15;
/// What phones have beyond that, as far as all cards and both back ends can do it. All uniforms of a program are one block of 64 KB.
pub const MOST_UNIFORM_VECTORS: usize = 2048;
pub const MOST_VARYING_VECTORS: usize = 28;
/// Units of one stage, and of all stages.
pub const TEXTURE_UNITS: usize = 16;
pub const COMBINED_TEXTURE_UNITS: usize = 96;
pub const DRAW_BUFFERS: usize = 8;
/// Large engines use more than the least that the rules of OpenGL ES ask for, because phones have more.
pub const UNIFORM_BLOCKS: usize = 16;
pub const COMBINED_UNIFORM_BLOCKS: usize = 60;
pub const UNIFORM_BUFFER_BINDINGS: usize = 72;
pub const MOST_UNIFORM_BUFFER_BINDINGS: usize = 216;
pub const UNIFORM_BLOCK_SIZE: usize = 65536;
pub const UNIFORM_BUFFER_ALIGNMENT: usize = 256;
/// A block at another place is copied.
pub const LEAST_UNIFORM_BUFFER_ALIGNMENT: usize = 4;
pub const STORAGE_BLOCKS: usize = 16;
pub const COMBINED_STORAGE_BLOCKS: usize = 2 * STORAGE_BLOCKS;
/// Blocks, counters, images in which it counts and buffers with attributes, of one stage together. Metal has 29 places for
/// buffers, and two are for the back end. No question of OpenGL ES asks for this number, so a program with more of them does
/// not link.
pub const STAGE_BUFFERS: usize = 27;
/// Places that stay free for attributes: for those of a vertex, those of an instance, and those that never change.
pub const LEAST_VERTEX_BUFFERS: usize = 3;
pub const STORAGE_BUFFER_BINDINGS: usize = 32;
pub const STORAGE_BLOCK_SIZE: usize = 1 << 27;
pub const STORAGE_BUFFER_ALIGNMENT: usize = 256;
pub const LEAST_STORAGE_BUFFER_ALIGNMENT: usize = 4;
pub const IMAGE_UNITS: usize = 8;
pub const IMAGE_UNIFORMS: usize = 4;
pub const ATOMIC_BUFFER_BINDINGS: usize = 1;
pub const ATOMIC_BUFFERS: usize = 1;
pub const ATOMIC_COUNTERS: usize = 8;
pub const ATOMIC_BUFFER_SIZE: usize = 32;
pub const FEEDBACK_COMPONENTS: usize = 64;
pub const FEEDBACK_SEPARATE_COMPONENTS: usize = 4;
pub const FEEDBACK_BUFFERS: usize = 4;
pub const TEXEL_OFFSET: (i32, i32) = (-8, 7);
pub const UNIFORM_LOCATIONS: usize = 1024;
pub const COMPUTE_GROUPS: usize = 65535;
pub const COMPUTE_GROUP_SIZE: [usize; 3] = [128, 128, 64];
pub const COMPUTE_INVOCATIONS: usize = 128;
pub const COMPUTE_SHARED_BYTES: usize = 16384;
pub const SAMPLES: usize = 4;
/// Where the samples lie in a pixel, as on every card.
pub const SAMPLE_PLACES: [[f32; 2]; SAMPLES] =
    [[0.375, 0.125], [0.875, 0.375], [0.125, 0.625], [0.625, 0.875]];
pub const PATCH_VERTICES: usize = 32;
pub const TESS_LEVEL: usize = 64;
pub const GEOMETRY_VERTICES: usize = 256;
pub const GEOMETRY_COMPONENTS: usize = 64;
pub const GEOMETRY_TOTAL_COMPONENTS: usize = 1024;
pub const GEOMETRY_INVOCATIONS: usize = 32;
pub const LINE_WIDTH: f32 = 64.0;
pub const TEXTURE_SIZE: usize = 8192;
/// Each card and both back ends can do this much. An app sees it only when somebody asks for a device with so much.
pub const MOST_TEXTURE_SIZE: usize = 16384;
pub const TEXTURE_3D_SIZE: usize = 2048;
pub const TEXTURE_LAYERS: usize = 256;
pub const MOST_TEXTURE_LAYERS: usize = 2048;
pub const TEXTURE_BUFFER_SIZE: usize = 65536;
pub const TEXTURE_BUFFER_ALIGNMENT: usize = 256;
pub const ANISOTROPY: usize = 16;
/// Characters of a message and of a name, with the zero at the end.
pub const DEBUG_MESSAGE: usize = 1024;
pub const DEBUG_LABEL: usize = 256;
/// Messages that wait for `glGetDebugMessageLog`, and groups inside each other.
pub const DEBUG_LOG: usize = 64;
pub const DEBUG_GROUPS: usize = 64;
