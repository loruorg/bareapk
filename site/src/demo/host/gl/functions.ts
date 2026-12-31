/** The functions of OpenGL ES, made from those of WebGL. Most have the same arguments, so their names and letters are enough. */

import type { Call } from "./call.ts";
import type { Names, Program } from "./objects.ts";
import { questions } from "./questions.ts";
import type { State } from "./state.ts";
import { uploads } from "./uploads.ts";

export type Handler = (call: Call) => unknown;
/** Functions with a form of their own. */
export type Special = Readonly<Record<string, Handler>>;

/** `GL_PRIMITIVE_RESTART_FIXED_INDEX`. WebGL has it on for ever and has no name for it. */
const RESTART = 0x8d69;
/** `GL_FIXED`, numbers with 16 bits behind the point. */
const FIXED = 0x140c;

/**
 * Objects among the first arguments: a letter for each, and `-` for a number. A capital letter is for functions that bind, which
 * take 0 for none and make an object for a new name.
 */
const objects: Readonly<Record<string, string>> = {
  glAttachShader: "ps",
  glBeginQuery: "-q",
  glBindAttribLocation: "p",
  glBindBufferBase: "--B",
  glBindBufferRange: "--B",
  glBindFramebuffer: "-F",
  glBindRenderbuffer: "-R",
  glBindSampler: "-M",
  glBindTexture: "-T",
  glBindTransformFeedback: "-X",
  glBindVertexArray: "V",
  glCompileShader: "s",
  glDetachShader: "ps",
  glFramebufferRenderbuffer: "---R",
  glFramebufferTexture2D: "---T",
  glFramebufferTextureLayer: "--T",
  glGetAttribLocation: "p",
  glGetFragDataLocation: "p",
  glGetUniformBlockIndex: "p",
  glSamplerParameterf: "m",
  glSamplerParameteri: "m",
  glValidateProgram: "p",
};

/** Names that differ in more than the start. */
const other: Readonly<Record<string, string>> = {
  glClearDepthf: "clearDepth",
  glDepthRangef: "depthRange",
};

function methodOf(name: string): string {
  return other[name] ?? name.charAt(2).toLowerCase() + name.slice(3);
}

/** Thrown away by the caller: the call names an object that does not exist. */
const NOTHING = Symbol("no object");

export function handlers(state: State, line: string): Handler | undefined {
  const [name = "", letters = ""] = line.split(" ");
  if (!name.startsWith("gl")) return special(state)[name];
  return special(state)[name] ?? uniform(state, name) ?? plain(state, name, letters);
}

const made = new WeakMap<State, Special>();

function special(state: State): Special {
  let all = made.get(state);
  if (!all) {
    all = { ...objectFunctions(state), ...drawing(state), ...uploads(state), ...questions(state) };
    made.set(state, all);
  }
  return all;
}

function method(state: State, name: string): ((...values: unknown[]) => unknown) | undefined {
  const found = (state.gl as unknown as Record<string, unknown>)[methodOf(name)];
  return typeof found === "function" ? (...values) => Reflect.apply(found, state.gl, values) : undefined;
}

function plain(state: State, name: string, letters: string): Handler | undefined {
  const run = method(state, name);
  if (!run) return undefined;
  const kinds = objects[name] ?? "";
  const read = [...letters].map((letter, i) => reader(state, name, letter, kinds.charAt(i)));
  return (call) => {
    const values = read.map((one) => one(call));
    if (!values.includes(NOTHING)) return run(...values);
    state.fail(state.gl.INVALID_VALUE);
    return 0;
  };
}

function reader(state: State, name: string, letter: string, kind: string): Handler {
  if (kind !== "" && kind !== "-") return objectReader(state, kind);
  switch (letter) {
    case "f":
      return (call) => call.float();
    case "q":
      return (call) => call.long();
    case "p":
      return addressReader(name);
    default:
      return (call) => call.int();
  }
}

function objectReader(state: State, kind: string): Handler {
  if (kind === "p") return (call) => state.programs.get(call.int())?.object ?? NOTHING;
  const all: Readonly<Record<string, Names<object>>> = {
    b: state.buffers,
    f: state.framebuffers,
    m: state.samplers,
    q: state.queries,
    r: state.renderbuffers,
    s: state.shaders,
    t: state.textures,
    v: state.arrays,
    x: state.feedbacks,
  };
  const names = all[kind.toLowerCase()];
  if (!names) throw new Error(`${kind} is no kind of an object`);
  return kind === kind.toLowerCase()
    ? (call) => names.get(call.int()) ?? NOTHING
    : (call) => names.bound(call.int());
}

function addressReader(name: string): Handler {
  if (/fv$/.test(name)) return (call) => call.floats();
  if (/uiv$/.test(name)) return (call) => call.unsigneds();
  if (/iv$/.test(name)) return (call) => call.ints();
  if (/(Location|Index)$/.test(name)) return (call) => call.text();
  return (call) => call.behind().place ?? 0;
}

/** `glUniform3fv` and its relatives have the number of elements, which WebGL sees at the list. */
function uniform(state: State, name: string): Handler | undefined {
  const parts = /^glUniform(Matrix)?[\dx]+(fv|iv|uiv|f|i|ui)$/.exec(name);
  const run = parts && method(state, name);
  if (!run) return undefined;
  const [, matrix, type = ""] = parts;
  const place = (call: Call) => state.program?.uniform(state.gl, call.int()) ?? null;
  if (!type.endsWith("v")) {
    const count = Number(/\d/.exec(name)?.[0]);
    const next = type === "f" ? (call: Call) => call.float() : (call: Call) => call.int();
    return (call) => {
      const at = place(call);
      run(at, ...Array.from({ length: count }, () => next(call)));
    };
  }
  const list = addressReader(name);
  return (call) => {
    const at = place(call);
    call.int();
    if (matrix) run(at, call.int() !== 0, list(call));
    else run(at, list(call));
  };
}

function objectFunctions(state: State): Special {
  const { gl } = state;
  const generate = (names: Names<object>) => (call: Call) => {
    const count = call.int();
    const { bytes } = call.behind();
    if (!bytes) return;
    const list = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    for (let i = 0; i < count; i++) list.setUint32(i * 4, names.make(), true);
  };
  const remove =
    <T extends object>(names: Names<T>, end: (object: T) => void) =>
    (call: Call) => {
      call.int();
      for (const name of call.unsigneds()) {
        const object = names.take(name);
        if (object) end(object);
      }
    };
  const linked = (run: (program: Program) => void) => (call: Call) => {
    const program = state.programs.get(call.int());
    if (program) run(program);
    else state.fail(gl.INVALID_VALUE);
  };
  return {
    glGenBuffers: generate(state.buffers),
    glGenFramebuffers: generate(state.framebuffers),
    glGenQueries: generate(state.queries),
    glGenRenderbuffers: generate(state.renderbuffers),
    glGenSamplers: generate(state.samplers),
    glGenTextures: generate(state.textures),
    glGenTransformFeedbacks: generate(state.feedbacks),
    glGenVertexArrays: generate(state.arrays),
    glDeleteBuffers: remove(state.buffers, (buffer) => {
      if (buffer === state.arrayBuffer) state.arrayBuffer = null;
      gl.deleteBuffer(buffer);
    }),
    glDeleteFramebuffers: remove(state.framebuffers, (object) => gl.deleteFramebuffer(object)),
    glDeleteQueries: remove(state.queries, (object) => gl.deleteQuery(object)),
    glDeleteRenderbuffers: remove(state.renderbuffers, (object) => gl.deleteRenderbuffer(object)),
    glDeleteSamplers: remove(state.samplers, (object) => gl.deleteSampler(object)),
    glDeleteTextures: remove(state.textures, (object) => gl.deleteTexture(object)),
    glDeleteTransformFeedbacks: remove(state.feedbacks, (object) => gl.deleteTransformFeedback(object)),
    glDeleteVertexArrays: remove(state.arrays, (object) => gl.deleteVertexArray(object)),

    glCreateProgram: () => state.programs.make(),
    glCreateShader: (call) => state.shaders.add(gl.createShader(call.int())),
    glDeleteProgram: (call) => gl.deleteProgram(state.programs.take(call.int())?.object ?? null),
    glDeleteShader: (call) => gl.deleteShader(state.shaders.take(call.int())),
    glLinkProgram: linked((program) => program.link(gl)),
    glShaderSource: (call) => {
      const shader = state.shaders.get(call.int());
      const text = call.text();
      if (shader) gl.shaderSource(shader, text);
      else state.fail(gl.INVALID_VALUE);
    },
    glTransformFeedbackVaryings: (call) => {
      const program = state.programs.get(call.int());
      call.int();
      const names = call.text().split("\n");
      if (program) gl.transformFeedbackVaryings(program.object, names, call.int());
    },
    glUseProgram: (call) => {
      const name = call.int();
      const program = state.programs.get(name);
      if (name !== 0 && !program) return state.fail(gl.INVALID_VALUE);
      state.program = program;
      gl.useProgram(program?.object ?? null);
    },
    glUniformBlockBinding: (call) => {
      const program = state.programs.get(call.int());
      if (!program) return state.fail(gl.INVALID_VALUE);
      state.fillBlocks();
      gl.uniformBlockBinding(program.object, call.int(), call.int());
    },
    // Work that no page has.
    glProgramParameteri: () => 0,
    glReleaseShaderCompiler: () => 0,

    glFenceSync: (call) => state.syncs.add(gl.fenceSync(call.int(), call.int())),
    glDeleteSync: (call) => gl.deleteSync(state.syncs.take(call.int())),
    // WebGL tells the state of a fence only between two tasks of the worker. The end of all work is what the app wants to know.
    glClientWaitSync: (call) => {
      if (!state.syncs.has(call.int())) return state.fail(gl.INVALID_VALUE);
      gl.finish();
      return gl.ALREADY_SIGNALED;
    },
    glWaitSync: () => 0,
  };
}

function drawing(state: State): Special {
  const { gl } = state;
  const drop = (call: Call): Uint32Array => {
    call.int();
    return call.unsigneds();
  };
  const invalidate: Handler = (call) => gl.invalidateFramebuffer(call.int(), Array.from(drop(call)));
  return {
    glBindBuffer: (call) => {
      const target = call.int();
      const buffer = state.buffers.bound(call.int());
      if (target === gl.ARRAY_BUFFER) state.arrayBuffer = buffer;
      gl.bindBuffer(target, buffer);
    },
    glDisable: (call) => {
      const what = call.int();
      if (what !== RESTART) gl.disable(what);
    },
    glEnable: (call) => {
      const what = call.int();
      if (what !== RESTART) gl.enable(what);
    },
    glDiscardFramebuffer: invalidate,
    glDrawBuffers: (call) => gl.drawBuffers(Array.from(drop(call))),
    glInvalidateFramebuffer: invalidate,
    glInvalidateSubFramebuffer: (call) => {
      const target = call.int();
      const list = Array.from(drop(call));
      gl.invalidateSubFramebuffer(target, list, call.int(), call.int(), call.int(), call.int());
    },

    clientVertices: (call) => {
      const [index, size, type, normalized] = [call.int(), call.int(), call.int(), call.int()];
      const [step, isWhole] = [call.int(), call.int()];
      const bytes = call.bytes();
      gl.bindBuffer(gl.ARRAY_BUFFER, state.hidden(index));
      if (type === FIXED) {
        gl.bufferData(gl.ARRAY_BUFFER, fromFixed(bytes, size, step), gl.STREAM_DRAW);
        gl.vertexAttribPointer(index, size, gl.FLOAT, false, 0, 0);
      } else {
        gl.bufferData(gl.ARRAY_BUFFER, bytes, gl.STREAM_DRAW);
        if (isWhole) gl.vertexAttribIPointer(index, size, type, step, 0);
        else gl.vertexAttribPointer(index, size, type, normalized !== 0, step, 0);
      }
      gl.bindBuffer(gl.ARRAY_BUFFER, state.arrayBuffer);
    },
    drawClientElements: (call) => {
      const [mode, count, type, instances] = [call.int(), call.int(), call.int(), call.int()];
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, state.hidden(-1));
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, call.bytes(), gl.STREAM_DRAW);
      if (instances < 0) gl.drawElements(mode, count, type, 0);
      else gl.drawElementsInstanced(mode, count, type, 0, instances);
      gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, null);
    },
  };
}

function fromFixed(bytes: Uint8Array, size: number, step: number): Float32Array {
  const data = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const count = Math.floor((bytes.byteLength - size * 4) / step) + 1;
  const place = (i: number) => Math.floor(i / size) * step + (i % size) * 4;
  return Float32Array.from({ length: count * size }, (_, i) => data.getInt32(place(i), true) / 65536);
}
