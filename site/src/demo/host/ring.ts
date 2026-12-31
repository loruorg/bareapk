/** Messages from the page to the program. The page never waits, and one thread of the program reads. */

import { word } from "./shared.ts";

const HEAD = 4;

/** Copies out of or into the ring, which can begin again in the middle of a message. */
function pieces(size: number, at: number, count: number): [number, number][] {
  const start = at % size;
  const first = Math.min(count, size - start);
  return first === count
    ? [[start, count]]
    : [
        [start, first],
        [0, count - first],
      ];
}

export class RingWriter {
  readonly #words: Int32Array;
  readonly #ring: Uint8Array;
  readonly #later: Uint8Array[] = [];
  #timer: ReturnType<typeof setTimeout> | undefined;

  constructor(words: SharedArrayBuffer, ring: SharedArrayBuffer) {
    this.#words = new Int32Array(words);
    this.#ring = new Uint8Array(ring);
  }

  send(text: string): void {
    const bytes = new TextEncoder().encode(text);
    if (bytes.length + HEAD > this.#ring.length) throw new RangeError(`a message of ${bytes.length} bytes is too long`);
    this.#later.push(bytes);
    this.#flush();
  }

  /** Nothing is sent after this. */
  close(): void {
    clearTimeout(this.#timer);
    this.#later.length = 0;
  }

  #flush(): void {
    clearTimeout(this.#timer);
    for (let next = this.#later[0]; next; next = this.#later[0]) {
      if (!this.#put(next)) {
        // The program is slower than the person. Nothing is lost.
        this.#timer = setTimeout(() => this.#flush(), 5);
        return;
      }
      this.#later.shift();
    }
  }

  #put(bytes: Uint8Array): boolean {
    const written = Atomics.load(this.#words, word.written) >>> 0;
    const used = (written - Atomics.load(this.#words, word.taken)) >>> 0;
    if (used + HEAD + bytes.length > this.#ring.length) return false;
    const head = new Uint8Array(new Uint32Array([bytes.length]).buffer);
    let at = written;
    for (const part of [head, bytes]) {
      let from = 0;
      for (const [start, count] of pieces(this.#ring.length, at, part.length)) {
        this.#ring.set(part.subarray(from, from + count), start);
        from += count;
      }
      at = (at + part.length) >>> 0;
    }
    Atomics.store(this.#words, word.written, at | 0);
    Atomics.notify(this.#words, word.written);
    return true;
  }
}

function copy(ring: Uint8Array, at: number, into: Uint8Array): void {
  let to = 0;
  for (const [start, count] of pieces(ring.length, at, into.length)) {
    into.set(ring.subarray(start, start + count), to);
    to += count;
  }
}

/** The next message, for the thread that asks. 0 after the time, and -n when the message needs n bytes. */
export function take(
  words: Int32Array,
  ring: Uint8Array,
  into: (count: number) => Uint8Array,
  room: number,
  timeout: number,
): number {
  const taken = Atomics.load(words, word.taken) >>> 0;
  const end = performance.now() + timeout;
  while (Atomics.load(words, word.written) >>> 0 === taken) {
    const left = timeout < 0 ? Number.POSITIVE_INFINITY : end - performance.now();
    if (left <= 0) return 0;
    Atomics.wait(words, word.written, taken | 0, left);
  }
  const head = new Uint8Array(HEAD);
  copy(ring, taken, head);
  const [length = 0] = new Uint32Array(head.buffer);
  if (length > room) return -length;
  copy(ring, (taken + HEAD) >>> 0, into(length));
  Atomics.store(words, word.taken, (taken + HEAD + length) | 0);
  return length;
}
