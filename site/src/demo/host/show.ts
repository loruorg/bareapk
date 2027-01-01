/** Puts the pictures of a program on a canvas with each refresh of the screen, in a worker or in the page. */

import { wholeOf } from "./memory.ts";
import { type Canvas, type Painter, painterFor } from "./painter.ts";
import { buffer, FRESH, place, screenWords, VERSION } from "./screen.ts";
import type { Kit } from "./shared.ts";

export type FromShow =
  /** The first picture, and each one of a new size. */
  { type: "size"; width: number; height: number } | { type: "failed"; text: string };
export type Hear = (message: FromShow) => void;

/** Times between refreshes that the median is taken from. */
const SAMPLES = 15;

/** The newest picture of one program. */
class Watched {
  readonly #kit: Kit;
  readonly #painter: Painter;
  readonly #hear: Hear;
  #words: Int32Array | undefined;
  #memory: Uint8Array;
  /** The number of the buffer that belongs to this side. */
  #mine = 2;
  #size = "";
  #looks = true;
  #last = 0;
  readonly #gaps: number[] = [];

  constructor(kit: Kit, painter: Painter, hear: Hear) {
    this.#kit = kit;
    this.#painter = painter;
    this.#hear = hear;
    this.#memory = new Uint8Array(kit.memory.buffer);
  }

  tellLooks(looks: boolean): void {
    this.#looks = looks;
    if (this.#words) Atomics.store(this.#words, place.looks, looks ? 1 : 0);
  }

  refresh(now: number): void {
    this.#words ??= this.#find();
    const words = this.#words;
    if (!words) return;
    this.#beat(words, now);
    if (!(Atomics.load(words, place.middle) & FRESH)) return;
    this.#mine = Atomics.exchange(words, place.middle, this.#mine) & 3;
    const picture = buffer(words, this.#mine);
    if (picture.address + picture.stride * picture.height > this.#memory.length) {
      // The memory has grown since the last look.
      this.#memory = new Uint8Array(wholeOf(this.#kit.memory));
    }
    this.#painter.paint(this.#memory, picture);
    const { width, height } = picture;
    if (this.#size !== `${width} ${height}`) {
      this.#size = `${width} ${height}`;
      this.#hear({ type: "size", width, height });
    }
  }

  #find(): Int32Array | undefined {
    const words = screenWords(this.#kit);
    const version = words ? Atomics.load(words, place.version) : 0;
    if (!words || version === 0) return undefined;
    if (version !== VERSION)
      throw new Error(`the program has version ${version} of the screen and the page ${VERSION}`);
    Atomics.store(words, place.looks, this.#looks ? 1 : 0);
    return words;
  }

  /** The clock of the app follows the screen. */
  #beat(words: Int32Array, now: number): void {
    const time = Math.round((performance.timeOrigin - this.#kit.start + now) * 1e6);
    const times = new BigInt64Array(words.buffer, words.byteOffset + place.beat * 4, 1);
    Atomics.store(times, 0, BigInt(time));
    const gap = now - this.#last;
    this.#last = now;
    this.#gaps.push(gap);
    if (this.#gaps.length < SAMPLES) return;
    const middle = this.#gaps.sort((a, b) => a - b)[SAMPLES >> 1] ?? 0;
    this.#gaps.length = 0;
    Atomics.store(words, place.interval, Math.round(middle * 1e6));
  }
}

export class Show {
  readonly #painter: Painter;
  readonly #hear: Hear;
  #watched: Watched | undefined;
  #looks = true;
  #request = 0;

  constructor(canvas: Canvas, hear: Hear) {
    this.#painter = painterFor(canvas);
    this.#hear = hear;
  }

  /** Shows the pictures of this program from now on. */
  watch(kit: Kit): void {
    this.#watched = new Watched(kit, this.#painter, this.#hear);
    this.#watched.tellLooks(this.#looks);
    this.#run();
  }

  /** Whether somebody sees the canvas. */
  look(looks: boolean): void {
    this.#looks = looks;
    this.#watched?.tellLooks(looks);
    this.#run();
  }

  /** The program has ended. Its last picture stays, and it can have come after the last refresh. */
  leave(): void {
    this.#refresh(performance.now());
    this.#watched = undefined;
    this.#run();
  }

  #run(): void {
    cancelAnimationFrame(this.#request);
    if (!this.#watched || !this.#looks) return;
    this.#request = requestAnimationFrame((now) => {
      this.#run();
      this.#refresh(now);
    });
  }

  #refresh(now: number): void {
    try {
      this.#watched?.refresh(now);
    } catch (error) {
      cancelAnimationFrame(this.#request);
      this.#watched = undefined;
      this.#hear({ type: "failed", text: error instanceof Error ? error.message : String(error) });
    }
  }
}
