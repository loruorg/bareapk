/// <reference types="vite/client" />
/** The loudspeaker of the page. */

import { wholeOf } from "./memory.ts";
import type { FromProgram } from "./sound-worklet.ts";
import worklet from "./sound-worklet.ts?worker&url";

/** What the mixer of the program makes in a second. The browser fits it to its device. */
const RATE = 48_000;

/** A computer without a loudspeaker shows the app all the same. */
const silence = () => {};

export class Sound {
  readonly #context: AudioContext;
  #node: Promise<AudioWorkletNode> | undefined;
  #isPaused = false;
  #isPlaying = false;

  /** Browsers allow sound only after a person has done something, so this is made in a click. */
  constructor() {
    this.#context = new AudioContext({ sampleRate: RATE, latencyHint: "interactive" });
    this.#context
      .resume()
      .then(() => this.#follow())
      .catch(silence);
  }

  /** Plays the ring at this place, or nothing. */
  play(memory: WebAssembly.Memory, at: number | undefined): void {
    this.#isPlaying = at !== undefined;
    this.#node ??= this.#make();
    void this.#node.then(
      (node) => node.port.postMessage({ memory: wholeOf(memory), at } satisfies FromProgram),
      silence,
    );
    this.#follow();
  }

  pause(paused: boolean): void {
    this.#isPaused = paused;
    this.#follow();
  }

  stop(): void {
    this.#context.close().catch(silence);
  }

  /** A device that plays silence takes power too. */
  #follow(): void {
    if (this.#context.state === "closed") return;
    const plays = this.#isPlaying && !this.#isPaused;
    (plays ? this.#context.resume() : this.#context.suspend()).catch(silence);
  }

  async #make(): Promise<AudioWorkletNode> {
    await this.#context.audioWorklet.addModule(worklet);
    const node = new AudioWorkletNode(this.#context, "speaker", { numberOfInputs: 0, outputChannelCount: [2] });
    node.connect(this.#context.destination);
    return node;
  }
}
