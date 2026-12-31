/** Reads the calls in a block, and writes answers into the memory of the program. */

import { wholeOf } from "../memory.ts";

/** What lies behind an address of a call. */
export type Behind =
  /** A place in a buffer, or nothing. */
  | { place: number; bytes?: undefined }
  /** Bytes that came with the call, or that stay as they are until it is done. */
  | { place?: undefined; bytes: Uint8Array };

export class Call {
  readonly #memory: WebAssembly.Memory;
  #bytes: Uint8Array;
  #whole: Int32Array;
  #floats: Float32Array;
  /** The next word. */
  at = 0;

  constructor(memory: WebAssembly.Memory) {
    this.#memory = memory;
    this.#bytes = new Uint8Array(memory.buffer);
    this.#whole = new Int32Array(memory.buffer);
    this.#floats = new Float32Array(memory.buffer);
  }

  /** The memory as words. It grows, so all of it up to `end` must be seen before. */
  words(end: number): Int32Array {
    this.#see(end);
    return this.#whole;
  }

  #see(end: number): void {
    if (end <= this.#bytes.length) return;
    const whole = wholeOf(this.#memory);
    this.#bytes = new Uint8Array(whole);
    this.#whole = new Int32Array(whole);
    this.#floats = new Float32Array(whole);
  }

  int(): number {
    return this.#whole[this.at++] ?? 0;
  }

  unsigned(): number {
    return this.int() >>> 0;
  }

  float(): number {
    return this.#floats[this.at++] ?? 0;
  }

  /** A number with 64 bits. */
  long(): number {
    const low = this.unsigned();
    return low + this.int() * 2 ** 32;
  }

  behind(): Behind {
    const kind = this.int();
    if (kind === 0) return { place: this.unsigned() };
    if (kind === 1) {
      const count = this.unsigned();
      const start = this.at * 4;
      this.at += (count + 3) >>> 2;
      return { bytes: this.#bytes.subarray(start, start + count) };
    }
    const address = this.unsigned();
    // The upper half of an address is for programs with 64 bits.
    this.at++;
    const room = this.unsigned();
    if (address === 0) return { place: 0 };
    // Nobody says how much room is behind most addresses for answers.
    this.#see(address + (room === 0xffffffff ? 4 : room));
    return { bytes: this.#bytes.subarray(address, address + room) };
  }

  /** The bytes of a call that always has some. */
  bytes(): Uint8Array {
    return this.behind().bytes ?? new Uint8Array(0);
  }

  text(): string {
    // The decoder takes no shared memory.
    return new TextDecoder().decode(this.bytes().slice());
  }

  floats(): Float32Array {
    const { buffer, byteOffset, byteLength } = this.#aligned();
    return new Float32Array(buffer, byteOffset, byteLength >>> 2);
  }

  ints(): Int32Array {
    const { buffer, byteOffset, byteLength } = this.#aligned();
    return new Int32Array(buffer, byteOffset, byteLength >>> 2);
  }

  unsigneds(): Uint32Array {
    const { buffer, byteOffset, byteLength } = this.#aligned();
    return new Uint32Array(buffer, byteOffset, byteLength >>> 2);
  }

  #aligned(): Uint8Array {
    const bytes = this.bytes();
    return bytes.byteOffset % 4 === 0 ? bytes : bytes.slice();
  }
}
