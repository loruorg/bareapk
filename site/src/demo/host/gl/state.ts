/** What a context knows beyond WebGL: the names of its objects, and the bindings that a hidden buffer must give back. */

import { Names, Program } from "./objects.ts";

export class State {
  readonly gl: WebGL2RenderingContext;
  readonly buffers: Names<WebGLBuffer>;
  readonly framebuffers: Names<WebGLFramebuffer>;
  readonly queries: Names<WebGLQuery>;
  readonly renderbuffers: Names<WebGLRenderbuffer>;
  readonly samplers: Names<WebGLSampler>;
  readonly shaders: Names<WebGLShader>;
  readonly syncs: Names<WebGLSync>;
  readonly textures: Names<WebGLTexture>;
  readonly feedbacks: Names<WebGLTransformFeedback>;
  readonly arrays: Names<WebGLVertexArrayObject>;
  readonly programs: Names<Program>;
  /** The extensions of WebGL that are on, with the names that OpenGL ES has for them. */
  readonly extensions: readonly string[];
  readonly renderer: string;
  program: Program | null = null;
  arrayBuffer: WebGLBuffer | null = null;
  /** Questions of this frame that had no answer yet. */
  waits = 0;
  #hasBlocks = false;
  /** Buffers for vertices and indices that are in the memory of the app. */
  readonly #hidden = new Map<number, WebGLBuffer>();
  #error = 0;

  constructor(gl: WebGL2RenderingContext) {
    this.gl = gl;
    this.buffers = new Names(() => gl.createBuffer());
    this.framebuffers = new Names(() => gl.createFramebuffer());
    this.queries = new Names(() => gl.createQuery());
    this.renderbuffers = new Names(() => gl.createRenderbuffer());
    this.samplers = new Names(() => gl.createSampler());
    this.shaders = new Names<WebGLShader>(() => null);
    this.syncs = new Names<WebGLSync>(() => null);
    this.textures = new Names(() => gl.createTexture());
    this.feedbacks = new Names(() => gl.createTransformFeedback());
    this.arrays = new Names(() => gl.createVertexArray());
    this.programs = new Names(() => new Program(gl.createProgram()));
    this.extensions = [...always, ...known.filter(([name]) => gl.getExtension(name)).map(([, own]) => own)];
    const debug = gl.getExtension("WEBGL_debug_renderer_info");
    this.renderer = String(gl.getParameter(debug ? debug.UNMASKED_RENDERER_WEBGL : gl.RENDERER));
  }

  hidden(number: number): WebGLBuffer | null {
    let buffer = this.#hidden.get(number);
    if (!buffer) {
      buffer = this.gl.createBuffer();
      this.#hidden.set(number, buffer);
    }
    return buffer;
  }

  /**
   * Puts zeros behind each place for a uniform block that has no buffer. WebGL draws nothing when one is missing, also when the
   * shader does not read it. Devices do.
   */
  fillBlocks(): void {
    if (this.#hasBlocks) return;
    this.#hasBlocks = true;
    const { gl } = this;
    const before = gl.getParameter(gl.UNIFORM_BUFFER_BINDING) as WebGLBuffer | null;
    const zeros = gl.createBuffer();
    gl.bindBuffer(gl.UNIFORM_BUFFER, zeros);
    gl.bufferData(gl.UNIFORM_BUFFER, Number(gl.getParameter(gl.MAX_UNIFORM_BLOCK_SIZE)), gl.STATIC_DRAW);
    const count = Number(gl.getParameter(gl.MAX_UNIFORM_BUFFER_BINDINGS));
    for (let i = 0; i < count; i++) {
      if (gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, i) === null) gl.bindBufferBase(gl.UNIFORM_BUFFER, i, zeros);
    }
    gl.bindBuffer(gl.UNIFORM_BUFFER, before);
  }

  /** Notes an error that WebGL does not see, because it did not get the call. */
  fail(error: number): void {
    if (this.#error === 0) this.#error = error;
  }

  takeError(): number {
    const own = this.#error;
    this.#error = 0;
    return own === 0 ? this.gl.getError() : own;
  }

  /** The name of an object, whatever it is. */
  nameOf(object: object): number {
    if (this.program && object === this.program.object) return this.programs.nameOf(this.program);
    const all = [
      this.buffers,
      this.framebuffers,
      this.renderbuffers,
      this.textures,
      this.arrays,
      this.samplers,
      this.feedbacks,
      this.queries,
      this.shaders,
    ];
    for (const names of all) {
      const name = names.nameOf(object);
      if (name !== 0) return name;
    }
    return 0;
  }
}

/** What each WebGL 2 has, under the names that apps for version 2 look for. */
const always = [
  "GL_EXT_blend_minmax",
  "GL_EXT_shader_texture_lod",
  "GL_EXT_sRGB",
  "GL_OES_depth24",
  "GL_OES_depth_texture",
  "GL_OES_element_index_uint",
  "GL_OES_fbo_render_mipmap",
  "GL_OES_packed_depth_stencil",
  "GL_OES_rgb8_rgba8",
  "GL_OES_standard_derivatives",
  "GL_OES_texture_float",
  "GL_OES_texture_half_float",
  "GL_OES_texture_half_float_linear",
  "GL_OES_texture_npot",
  "GL_OES_vertex_array_object",
];

const known = [
  ["EXT_color_buffer_float", "GL_EXT_color_buffer_float"],
  ["EXT_color_buffer_half_float", "GL_EXT_color_buffer_half_float"],
  ["EXT_float_blend", "GL_EXT_float_blend"],
  ["EXT_texture_filter_anisotropic", "GL_EXT_texture_filter_anisotropic"],
  ["OES_texture_float_linear", "GL_OES_texture_float_linear"],
  ["WEBGL_compressed_texture_astc", "GL_KHR_texture_compression_astc_ldr"],
  ["WEBGL_compressed_texture_etc", "GL_OES_compressed_ETC1_RGB8_texture"],
  ["WEBGL_compressed_texture_s3tc", "GL_EXT_texture_compression_s3tc"],
] as const;
