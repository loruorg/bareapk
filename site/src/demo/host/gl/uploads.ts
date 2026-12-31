/** Functions with bytes for buffers and textures. */

import type { Call } from "./call.ts";
import { internalFormat, pixelType, pixelView } from "./formats.ts";
import type { Special } from "./functions.ts";
import type { State } from "./state.ts";

export function uploads(state: State): Special {
  const { gl } = state;
  /** The pixels of a call: a view of them, a place in a buffer, or null. */
  const pixels = (call: Call, type: number): ArrayBufferView | number | null => {
    const { bytes, place } = call.behind();
    if (bytes) return pixelView(gl, bytes, type);
    return place === 0 && gl.getParameter(gl.PIXEL_UNPACK_BUFFER_BINDING) === null ? null : (place ?? 0);
  };
  const ints = (call: Call, count: number): number[] => Array.from({ length: count }, () => call.int());
  type Many = (...values: unknown[]) => void;
  const run = (name: "texImage2D" | "texImage3D" | "texSubImage2D" | "texSubImage3D"): Many => {
    const method = gl[name] as Many;
    return (...values) => Reflect.apply(method, gl, values);
  };
  const image = (name: "texImage2D" | "texImage3D", count: number) => {
    const method = run(name);
    return (call: Call) => {
      const [target, level, internal = 0, ...rest] = ints(call, count);
      const type = rest.at(-1) ?? 0;
      const numbers = [target, level, internalFormat(gl, internal, type), ...rest.slice(0, -1), pixelType(gl, type)];
      method(...numbers, pixels(call, type));
    };
  };
  const part = (name: "texSubImage2D" | "texSubImage3D", count: number) => {
    const method = run(name);
    return (call: Call) => {
      const numbers = ints(call, count);
      const type = numbers.pop() ?? 0;
      method(...numbers, pixelType(gl, type), pixels(call, type));
    };
  };
  /** `glCompressedTexImage2D` has the number of bytes before the bytes. */
  const packed = (name: string, count: number) => {
    const method = (gl as unknown as Record<string, unknown>)[name] as Many;
    return (call: Call) => {
      const numbers = ints(call, count);
      const size = call.int();
      const { bytes, place } = call.behind();
      const rest = bytes ? [bytes] : [size, place];
      Reflect.apply(method, gl, [...numbers, ...rest]);
    };
  };
  const setting =
    (set: (target: number, what: number, value: number) => void, isFloat: boolean) =>
    (call: Call): void => {
      const [target, what] = [call.int(), call.int()];
      const list = isFloat ? call.floats() : call.ints();
      set(target, what, list[0] ?? 0);
    };
  const samplerSetting = (isFloat: boolean) => (call: Call) => {
    const sampler = state.samplers.get(call.int());
    const what = call.int();
    const [value = 0] = isFloat ? call.floats() : call.ints();
    if (!sampler) return state.fail(gl.INVALID_OPERATION);
    if (isFloat) gl.samplerParameterf(sampler, what, value);
    else gl.samplerParameteri(sampler, what, value);
  };

  return {
    glBufferData: (call) => {
      const [target, size] = [call.int(), call.unsigned()];
      const { bytes } = call.behind();
      const usage = call.int();
      if (bytes) gl.bufferData(target, bytes, usage);
      else gl.bufferData(target, size, usage);
    },
    glBufferSubData: (call) => {
      const [target, first] = [call.int(), call.unsigned()];
      call.int();
      gl.bufferSubData(target, first, call.bytes());
    },
    readBuffer: (call) => {
      const [target, first] = [call.int(), call.unsigned()];
      call.int();
      gl.getBufferSubData(target, first, call.bytes());
    },
    glTexImage2D: image("texImage2D", 8),
    glTexImage3D: image("texImage3D", 9),
    glTexSubImage2D: part("texSubImage2D", 8),
    glTexSubImage3D: part("texSubImage3D", 10),
    glCompressedTexImage2D: packed("compressedTexImage2D", 6),
    glCompressedTexImage3D: packed("compressedTexImage3D", 7),
    glCompressedTexSubImage2D: packed("compressedTexSubImage2D", 7),
    glCompressedTexSubImage3D: packed("compressedTexSubImage3D", 9),
    glTexParameterfv: setting((target, what, value) => gl.texParameterf(target, what, value), true),
    glTexParameteriv: setting((target, what, value) => gl.texParameteri(target, what, value), false),
    glSamplerParameterfv: samplerSetting(true),
    glSamplerParameteriv: samplerSetting(false),
    glReadPixels: (call) => {
      const [x = 0, y = 0, width = 0, height = 0, format = 0, type = 0] = ints(call, 6);
      const { bytes, place } = call.behind();
      if (!bytes) {
        gl.readPixels(x, y, width, height, format, pixelType(gl, type), place ?? 0);
        return;
      }
      const view = pixelView(gl, bytes, type);
      gl.readPixels(x, y, width, height, format, pixelType(gl, type), view);
      // The view is a copy when the address does not fit to the numbers.
      if (view.buffer !== bytes.buffer) bytes.set(new Uint8Array(view.buffer, view.byteOffset, view.byteLength));
    },
  };
}
