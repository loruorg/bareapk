/** Writes answers of WebGL into the memory of the program, in the form that OpenGL ES has for them. */

import type { Call } from "./call.ts";

export type NumberKind = "int" | "float" | "long" | "flag";

export function putNumbers(to: Uint8Array, values: readonly number[], kind: NumberKind): void {
  const size = { int: 4, float: 4, long: 8, flag: 1 }[kind];
  const data = new DataView(to.buffer, to.byteOffset, Math.min(to.byteLength, values.length * size));
  values.slice(0, Math.floor(data.byteLength / size)).forEach((value, i) => {
    const at = i * size;
    if (kind === "float") data.setFloat32(at, value, true);
    else if (kind === "flag") data.setUint8(at, value === 0 ? 0 : 1);
    else if (kind === "long") data.setBigInt64(at, BigInt(Math.round(value)), true);
    else data.setInt32(at, value > 0x7fffffff ? value : Math.round(value), true);
  });
}

/** Writes where the next address of the call points. */
export function answer(call: Call, values: readonly number[], kind: NumberKind = "int"): void {
  const { bytes } = call.behind();
  if (bytes) putNumbers(bytes, values, kind);
}

/** A text with a zero at its end, for a room, the address of its length, and its own address. */
export function answerText(call: Call, room: number, text: string, rest: () => void = () => {}): void {
  const encoded = new TextEncoder().encode(text);
  const length = Math.max(Math.min(encoded.length, room - 1), 0);
  answer(call, [length]);
  rest();
  const { bytes } = call.behind();
  if (!bytes || room <= 0) return;
  bytes.set(encoded.subarray(0, length));
  bytes[length] = 0;
}

/** One value of WebGL as numbers. `nameOf` has the numbers of objects. */
export function numbers(value: unknown, nameOf: (object: object) => number): number[] {
  if (typeof value === "number") return [value];
  if (typeof value === "boolean") return [value ? 1 : 0];
  if (Array.isArray(value)) return value.flatMap((v: unknown) => numbers(v, nameOf));
  if (ArrayBuffer.isView(value) && !(value instanceof DataView)) return Array.from(value as Float32Array, Number);
  return typeof value === "object" && value !== null ? [nameOf(value)] : [0];
}
