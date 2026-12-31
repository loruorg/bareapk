/** Takes the sound of the program out of its ring. The words are those of `crates/bareapk-media/src/device/web.rs`. */

export interface FromProgram {
  readonly memory: ArrayBufferLike;
  /** Where the ring is, or nothing when the program does not play. */
  readonly at: number | undefined;
}

const word = { isOpen: 1, written: 2, taken: 3, isHeard: 4, samples: 16 } as const;
const FRAMES = 4096;

declare class AudioWorkletProcessor {
  readonly port: MessagePort;
}
declare function registerProcessor(name: string, kind: new () => AudioWorkletProcessor): void;

class Speaker extends AudioWorkletProcessor {
  #words: Int32Array | undefined;
  #samples: Float32Array<ArrayBufferLike> = new Float32Array();

  constructor() {
    super();
    this.port.onmessage = ({ data: { memory, at } }: MessageEvent<FromProgram>) => {
      if (this.#words) Atomics.store(this.#words, word.isHeard, 0);
      this.#words = at === undefined ? undefined : new Int32Array(memory, at, word.samples);
      if (at !== undefined) this.#samples = new Float32Array(memory, at + 4 * word.samples, 2 * FRAMES);
    };
  }

  process(_inputs: Float32Array[][], [out]: Float32Array[][]): boolean {
    const words = this.#words;
    const [left, right] = out ?? [];
    if (!words || !left || !right || Atomics.load(words, word.isOpen) === 0) return true;
    const taken = Atomics.load(words, word.taken);
    if (Atomics.exchange(words, word.isHeard, 1) === 0) return true;
    // Without enough frames there is silence, and the next ones play when they come.
    const count = Math.min((Atomics.load(words, word.written) - taken) >>> 0, left.length);
    for (let i = 0; i < count; i++) {
      const at = 2 * (((taken + i) >>> 0) % FRAMES);
      left[i] = this.#samples[at] ?? 0;
      right[i] = this.#samples[at + 1] ?? 0;
    }
    Atomics.store(words, word.taken, (taken + count) | 0);
    return true;
  }
}

registerProcessor("speaker", Speaker);
