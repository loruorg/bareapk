/** Functions that answer. WebGL returns objects, lists and texts where OpenGL ES writes numbers to an address. */

import { answer, answerText, type NumberKind, numbers } from "./answers.ts";
import type { Call } from "./call.ts";
import type { Special } from "./functions.ts";
import type { State } from "./state.ts";

/** Words that OpenGL ES has and WebGL does not, with their answers. */
const known: ReadonlyMap<number, number[]> = new Map([
  // The version, and the program binaries and compressed shaders that no page has.
  [0x821b, [3]],
  [0x821c, [0]],
  [0x87fe, [0]],
  [0x87ff, []],
  [0x8df8, []],
  [0x8df9, [0]],
  [0x8dfa, [1]],
  // `GL_PRIMITIVE_RESTART_FIXED_INDEX`, which is always on.
  [0x8d69, [1]],
]);
const NUM_COMPRESSED_TEXTURE_FORMATS = 0x86a2;
const NUM_EXTENSIONS = 0x821d;
const INFO_LOG_LENGTH = 0x8b84;
const SHADER_SOURCE_LENGTH = 0x8b88;
const ACTIVE_UNIFORM_MAX_LENGTH = 0x8b87;
const ACTIVE_ATTRIBUTE_MAX_LENGTH = 0x8b8a;
const ACTIVE_UNIFORM_BLOCK_MAX_NAME_LENGTH = 0x8a35;
const UNIFORM_BLOCK_NAME_LENGTH = 0x8a41;
const TRANSFORM_FEEDBACK_VARYING_MAX_LENGTH = 0x8c76;
const PROGRAM_BINARY_LENGTH = 0x8741;
const NUM_SAMPLE_COUNTS = 0x9380;
const UNIFORM_NAME_LENGTH = 0x8a39;
const GL_CONTEXT_LOST = 0x0507;
/** An app that asks more often in one frame whether an answer is there does nothing else until it is. */
const PATIENCE = 200;

export function questions(state: State): Special {
  const { gl } = state;
  const plain = (value: unknown) => numbers(value, (object) => state.nameOf(object));
  /** Longest of some names, with the zero of C. */
  const longest = (count: number, name: (i: number) => string | undefined): number =>
    Math.max(0, ...Array.from({ length: count }, (_, i) => (name(i)?.length ?? -1) + 1));
  const length = (text: string | null) => (text ? text.length + 1 : 0);

  const parameter = (what: number): number[] => {
    if (what === NUM_EXTENSIONS) return [state.extensions.length];
    if (what === NUM_COMPRESSED_TEXTURE_FORMATS) return [plain(gl.getParameter(gl.COMPRESSED_TEXTURE_FORMATS)).length];
    return known.get(what) ?? plain(gl.getParameter(what));
  };
  const get =
    (kind: NumberKind) =>
    (call: Call): void =>
      answer(call, parameter(call.int()), kind);

  /** `glGetTexParameteriv` and all others with two words and an address. */
  const pair =
    (ask: (first: number, what: number) => unknown, kind: NumberKind = "int") =>
    (call: Call): void => {
      const [first, what] = [call.int(), call.int()];
      answer(call, plain(ask(first, what)), kind);
    };
  const program = (call: Call): WebGLProgram | undefined => {
    const found = state.programs.get(call.int())?.object;
    if (!found) state.fail(gl.INVALID_VALUE);
    return found;
  };
  const is = (names: { get(name: number): object | null }, ask: (object: never) => boolean) => (call: Call) => {
    const object = names.get(call.int());
    return object !== null && ask(object as never);
  };

  const programValue = (object: WebGLProgram, what: number): unknown => {
    const count = (word: number) => Number(gl.getProgramParameter(object, word));
    switch (what) {
      case INFO_LOG_LENGTH:
        return length(gl.getProgramInfoLog(object));
      case ACTIVE_UNIFORM_MAX_LENGTH:
        return longest(count(gl.ACTIVE_UNIFORMS), (i) => gl.getActiveUniform(object, i)?.name);
      case ACTIVE_ATTRIBUTE_MAX_LENGTH:
        return longest(count(gl.ACTIVE_ATTRIBUTES), (i) => gl.getActiveAttrib(object, i)?.name);
      case ACTIVE_UNIFORM_BLOCK_MAX_NAME_LENGTH:
        return longest(count(gl.ACTIVE_UNIFORM_BLOCKS), (i) => gl.getActiveUniformBlockName(object, i) ?? undefined);
      case TRANSFORM_FEEDBACK_VARYING_MAX_LENGTH:
        return longest(
          count(gl.TRANSFORM_FEEDBACK_VARYINGS),
          (i) => gl.getTransformFeedbackVarying(object, i)?.name,
        );
      case PROGRAM_BINARY_LENGTH:
        return 0;
      default:
        return gl.getProgramParameter(object, what);
    }
  };
  const shaderValue = (object: WebGLShader, what: number): unknown => {
    if (what === INFO_LOG_LENGTH) return length(gl.getShaderInfoLog(object));
    if (what === SHADER_SOURCE_LENGTH) return length(gl.getShaderSource(object));
    return gl.getShaderParameter(object, what);
  };
  const shaderText = (text: (shader: WebGLShader) => string | null) => (call: Call) => {
    const shader = state.shaders.get(call.int());
    const room = call.int();
    if (shader) answerText(call, room, text(shader) ?? "");
    else state.fail(gl.INVALID_VALUE);
  };

  /** Name, size and type of an attribute, a uniform or an output. */
  const active = (ask: (object: WebGLProgram, index: number) => WebGLActiveInfo | null) => (call: Call) => {
    const object = program(call);
    const [index, room] = [call.int(), call.int()];
    const info = object ? ask(object, index) : null;
    if (!info) return state.fail(gl.INVALID_VALUE);
    answerText(call, room, info.name, () => {
      answer(call, [info.size]);
      answer(call, [info.type]);
    });
  };
  const uniformValue = (kind: NumberKind) => (call: Call) => {
    const own = state.programs.get(call.int());
    const place = own?.uniform(gl, call.int());
    if (own && place) answer(call, plain(gl.getUniform(own.object, place)), kind);
    else state.fail(gl.INVALID_OPERATION);
  };
  const vertexValue = (kind: NumberKind) =>
    pair((index, what) => {
      // The current value is a list of floats, and the buffer an object.
      return gl.getVertexAttrib(index, what) as unknown;
    }, kind);
  const samplerValue = (kind: NumberKind) =>
    pair((name, what) => {
      const sampler = state.samplers.get(name);
      return sampler ? gl.getSamplerParameter(sampler, what) : state.fail(gl.INVALID_OPERATION);
    }, kind);

  return {
    textOf: (call) => {
      const which = call.int();
      answerText(call, call.int(), which === 0 ? state.renderer : state.extensions.join(" "));
    },
    glGetError: () => {
      const error = state.takeError();
      return error === gl.CONTEXT_LOST_WEBGL ? GL_CONTEXT_LOST : error;
    },
    glGetBooleanv: get("flag"),
    glGetFloatv: get("float"),
    glGetIntegerv: get("int"),
    glGetInteger64v: get("long"),
    glGetIntegeri_v: (call) => {
      const [what, index] = [call.int(), call.int()];
      answer(call, plain(gl.getIndexedParameter(what, index)));
    },
    glIsBuffer: is(state.buffers, (object) => gl.isBuffer(object)),
    glIsFramebuffer: is(state.framebuffers, (object) => gl.isFramebuffer(object)),
    glIsProgram: is(state.programs, () => true),
    glIsQuery: is(state.queries, (object) => gl.isQuery(object)),
    glIsRenderbuffer: is(state.renderbuffers, (object) => gl.isRenderbuffer(object)),
    glIsSampler: is(state.samplers, (object) => gl.isSampler(object)),
    glIsShader: is(state.shaders, (object) => gl.isShader(object)),
    glIsSync: is(state.syncs, (object) => gl.isSync(object)),
    glIsTexture: is(state.textures, (object) => gl.isTexture(object)),
    glIsTransformFeedback: is(state.feedbacks, (object) => gl.isTransformFeedback(object)),
    glIsVertexArray: is(state.arrays, (object) => gl.isVertexArray(object)),

    glGetProgramiv: (call) => {
      const object = program(call);
      if (object) answer(call, plain(programValue(object, call.int())));
    },
    glGetShaderiv: (call) => {
      const shader = state.shaders.get(call.int());
      if (shader) answer(call, plain(shaderValue(shader, call.int())));
      else state.fail(gl.INVALID_VALUE);
    },
    glGetProgramInfoLog: (call) => {
      const object = program(call);
      if (object) answerText(call, call.int(), gl.getProgramInfoLog(object) ?? "");
    },
    glGetShaderInfoLog: shaderText((shader) => gl.getShaderInfoLog(shader)),
    glGetShaderSource: shaderText((shader) => gl.getShaderSource(shader)),
    glGetShaderPrecisionFormat: (call) => {
      const format = gl.getShaderPrecisionFormat(call.int(), call.int());
      answer(call, [format?.rangeMin ?? 0, format?.rangeMax ?? 0]);
      answer(call, [format?.precision ?? 0]);
    },
    glGetAttachedShaders: (call) => {
      const object = program(call);
      const most = call.int();
      const list = plain(object ? gl.getAttachedShaders(object) : []).slice(0, most);
      answer(call, [list.length]);
      answer(call, list);
    },
    glGetActiveAttrib: active((object, index) => gl.getActiveAttrib(object, index)),
    glGetActiveUniform: active((object, index) => gl.getActiveUniform(object, index)),
    glGetTransformFeedbackVarying: active((object, index) => gl.getTransformFeedbackVarying(object, index)),
    glGetUniformLocation: (call) => {
      const own = state.programs.get(call.int());
      const name = call.text();
      if (own) return own.place(gl, name);
      state.fail(gl.INVALID_VALUE);
      return -1;
    },
    glGetUniformfv: uniformValue("float"),
    glGetUniformiv: uniformValue("int"),
    glGetUniformuiv: uniformValue("int"),
    glGetUniformIndices: (call) => {
      const object = program(call);
      call.int();
      const names = call.text().split("\n");
      if (object) answer(call, plain(gl.getUniformIndices(object, names)));
    },
    glGetActiveUniformsiv: (call) => {
      const object = program(call);
      call.int();
      const [indices, what] = [Array.from(call.unsigneds()), call.int()];
      if (!object) return;
      const names = () => indices.map((i) => length(gl.getActiveUniform(object, i)?.name ?? null));
      answer(call, what === UNIFORM_NAME_LENGTH ? names() : plain(gl.getActiveUniforms(object, indices, what)));
    },
    glGetActiveUniformBlockiv: (call) => {
      const object = program(call);
      const [index, what] = [call.int(), call.int()];
      if (!object) return;
      const isLength = what === UNIFORM_BLOCK_NAME_LENGTH;
      const name = () => length(gl.getActiveUniformBlockName(object, index));
      answer(call, isLength ? [name()] : plain(gl.getActiveUniformBlockParameter(object, index, what)));
    },
    glGetActiveUniformBlockName: (call) => {
      const object = program(call);
      const [index, room] = [call.int(), call.int()];
      if (object) answerText(call, room, gl.getActiveUniformBlockName(object, index) ?? "");
    },

    glGetBufferParameteriv: pair((target, what) => gl.getBufferParameter(target, what)),
    glGetTexParameterfv: pair((target, what) => gl.getTexParameter(target, what), "float"),
    glGetTexParameteriv: pair((target, what) => gl.getTexParameter(target, what)),
    glGetSamplerParameterfv: samplerValue("float"),
    glGetSamplerParameteriv: samplerValue("int"),
    glGetRenderbufferParameteriv: pair((target, what) => gl.getRenderbufferParameter(target, what)),
    glGetFramebufferAttachmentParameteriv: (call) => {
      const [target, point, what] = [call.int(), call.int(), call.int()];
      answer(call, plain(gl.getFramebufferAttachmentParameter(target, point, what)));
    },
    glGetVertexAttribfv: vertexValue("float"),
    glGetVertexAttribiv: vertexValue("int"),
    glGetVertexAttribIiv: vertexValue("int"),
    glGetVertexAttribIuiv: vertexValue("int"),
    glGetInternalformativ: (call) => {
      const [target, internal, what, room] = [call.int(), call.int(), call.int(), call.int()];
      const counts = plain(gl.getInternalformatParameter(target, internal, gl.SAMPLES));
      answer(call, what === NUM_SAMPLE_COUNTS ? [counts.length] : counts.slice(0, room));
    },
    glGetQueryiv: pair((target, what) => gl.getQuery(target, what)),
    glGetQueryObjectuiv: (call) => {
      const query = state.queries.get(call.int());
      const what = call.int();
      if (!query) return state.fail(gl.INVALID_OPERATION);
      // The answer comes only between two frames. An app that waits for it in the middle of one gets "seen".
      const isThere = Boolean(gl.getQueryParameter(query, gl.QUERY_RESULT_AVAILABLE));
      const result = isThere ? plain(gl.getQueryParameter(query, gl.QUERY_RESULT)) : [1];
      if (!isThere) state.waits++;
      answer(call, what === gl.QUERY_RESULT ? result : [Number(isThere || state.waits > PATIENCE)]);
    },
    glGetSynciv: (call) => {
      const sync = state.syncs.get(call.int());
      const [what] = [call.int(), call.int()];
      const values = sync ? plain(gl.getSyncParameter(sync, what)) : [];
      answer(call, [values.length]);
      answer(call, values);
    },
  };
}
