/**
 * All bytes of the memory. A worker that began while another thread made the memory longer still has the old length. Growing by
 * nothing brings the present one.
 */
export function wholeOf(memory: WebAssembly.Memory): ArrayBufferLike {
  memory.grow(0);
  return memory.buffer;
}

/** Views of the linear memory. It grows under the hands of all threads, and an old view does not see the new part. */

export class Views {
  readonly #memory: WebAssembly.Memory;
  #bytes: Uint8Array;
  #data: DataView;

  constructor(memory: WebAssembly.Memory) {
    this.#memory = memory;
    this.#bytes = new Uint8Array(memory.buffer);
    this.#data = new DataView(memory.buffer);
  }

  #refresh(end: number): void {
    if (end <= this.#bytes.length) return;
    const whole = wholeOf(this.#memory);
    this.#bytes = new Uint8Array(whole);
    this.#data = new DataView(whole);
  }

  bytes(at: number, count: number): Uint8Array {
    const start = at >>> 0;
    const length = count >>> 0;
    this.#refresh(start + length);
    return this.#bytes.subarray(start, start + length);
  }

  /** The decoder takes no shared memory. */
  text(at: number, count: number): string {
    return new TextDecoder().decode(this.bytes(at, count).slice());
  }

  u8(at: number): number {
    this.#refresh((at >>> 0) + 1);
    return this.#data.getUint8(at >>> 0);
  }

  u32(at: number): number {
    this.#refresh((at >>> 0) + 4);
    return this.#data.getUint32(at >>> 0, true);
  }

  /** Counts up to 2^53, which is more than any size or time here. */
  u64(at: number): number {
    return this.u32(at) + this.u32((at >>> 0) + 4) * 2 ** 32;
  }

  set8(at: number, value: number): void {
    this.#refresh((at >>> 0) + 1);
    this.#data.setUint8(at >>> 0, value);
  }

  set16(at: number, value: number): void {
    this.#refresh((at >>> 0) + 2);
    this.#data.setUint16(at >>> 0, value, true);
  }

  set32(at: number, value: number): void {
    this.#refresh((at >>> 0) + 4);
    this.#data.setUint32(at >>> 0, value, true);
  }

  set64(at: number, value: number): void {
    this.set32(at, value % 2 ** 32);
    this.set32((at >>> 0) + 4, Math.floor(value / 2 ** 32));
  }
}

/** The limits of the memory that a program imports, in pages. JavaScript does not tell them. */
export function memoryLimits(program: Uint8Array): { initial: number; maximum: number } {
  let at = 8;
  const number = (): number => {
    let value = 0;
    for (let shift = 0; ; shift += 7) {
      const byte = program[at++];
      if (byte === undefined) throw new Error("the program is cut off");
      value += (byte & 0x7f) * 2 ** shift;
      if (byte < 0x80) return value;
    }
  };
  while (at < program.length) {
    const section = program[at++];
    const end = number() + at;
    if (section !== 2) {
      at = end;
      continue;
    }
    for (let left = number(); left > 0; left--) {
      for (let name = 0; name < 2; name++) at = number() + at;
      const kind = program[at++];
      if (kind === 0) number();
      else if (kind === 1) {
        at++;
        limits();
      } else if (kind === 2) return limits();
      else if (kind === 3) at += 2;
      else throw new Error(`the program has an import of the unknown kind ${kind}`);
    }
    at = end;
  }
  throw new Error("the program does not import its memory");

  function limits(): { initial: number; maximum: number } {
    const flags = number();
    const initial = number();
    return { initial, maximum: flags & 1 ? number() : 65536 };
  }
}

const PAGE = 1 << 16;
/**
 * Smaller limits for browsers that refuse the one of the program, in megabytes. The program takes all of it at its start, because
 * no browser is safe for threads when the memory grows later. Pages that nobody touches cost nothing. Below the last one no app
 * has room.
 */
const LIMITS = [768, 640, 512, 384, 320];

/** Makes the memory of a program. A browser sets the whole limit aside at once, and one on a phone can refuse that. */
export function memoryFor({ initial, maximum }: { initial: number; maximum: number }): WebAssembly.Memory {
  const smaller = LIMITS.map((size) => (size << 20) / PAGE).filter((pages) => pages < maximum && pages >= initial);
  for (const limit of [maximum, ...smaller]) {
    try {
      return new WebAssembly.Memory({ initial, maximum: limit, shared: true });
    } catch (error) {
      if (!(error instanceof RangeError) || limit === smaller.at(-1)) throw error;
    }
  }
  throw new RangeError("the browser gives no memory");
}
