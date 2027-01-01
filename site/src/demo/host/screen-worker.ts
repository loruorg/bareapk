/**
 * The worker that draws the pictures of the program. It never waits, because a canvas shows its picture only when its worker has
 * nothing to do.
 */

import type { Here } from "./hired.ts";
import { wholeOf } from "./memory.ts";
import { type Painter, painterFor } from "./painter.ts";
import { buffer, FRESH, place, screenWords, VERSION } from "./screen.ts";
import type { Kit } from "./shared.ts";

export type ToScreen =
  /** The canvas of the page. Without one, each picture goes to the page in a message. */
  | { type: "canvas"; canvas?: OffscreenCanvas }
  /** One picture of a message is in the page now. */
  | { type: "seen" }
  /** Shows the pictures of this program from now on. */
  | { type: "watch"; kit: Kit }
  /** Whether somebody sees the canvas. */
  | { type: "looks"; looks: boolean }
  /** The program has ended. Its last picture stays. */
  | { type: "leave" };

export type FromScreen =
  /** The first picture, and each one of a new size. */
  | { type: "size"; width: number; height: number }
  | { type: "picture"; picture: ImageBitmap }
  | { type: "failed"; text: string };

/** Times between refreshes that the median is taken from. */
const SAMPLES = 15;
/** Pictures on their way to the page. The program makes no new ones for a page that does not show them. */
const AHEAD = 2;

let painter: Painter | undefined;
let looks = true;
let watched: Watched | undefined;
let request = 0;
let away = 0;

const post = (message: FromScreen, transfer: Transferable[] = []) => self.postMessage(message, { transfer });

/** A canvas that nobody sees gives each of its pictures away. */
function hidden(): Painter {
  const canvas = new OffscreenCanvas(1, 1);
  return painterFor(canvas, () => {
    const picture = canvas.transferToImageBitmap();
    away++;
    post({ type: "picture", picture }, [picture]);
  });
}

class Watched {
  readonly #kit: Kit;
  #words: Int32Array | undefined;
  #memory: Uint8Array;
  /** The number of the buffer that belongs to this side. */
  #mine = 2;
  #size = "";
  #last = 0;
  readonly #gaps: number[] = [];

  constructor(kit: Kit) {
    this.#kit = kit;
    this.#memory = new Uint8Array(kit.memory.buffer);
  }

  tellLooks(): void {
    if (this.#words) Atomics.store(this.#words, place.looks, looks ? 1 : 0);
  }

  refresh(now: number): void {
    this.#words ??= this.#find();
    const words = this.#words;
    if (!words || !painter) return;
    this.#beat(words, now);
    if (away >= AHEAD || !(Atomics.load(words, place.middle) & FRESH)) return;
    this.#mine = Atomics.exchange(words, place.middle, this.#mine) & 3;
    const picture = buffer(words, this.#mine);
    if (picture.address + picture.stride * picture.height > this.#memory.length) {
      // The memory has grown since the last look.
      this.#memory = new Uint8Array(wholeOf(this.#kit.memory));
    }
    painter.paint(this.#memory, picture);
    const { width, height } = picture;
    if (this.#size !== `${width} ${height}`) {
      this.#size = `${width} ${height}`;
      post({ type: "size", width, height });
    }
  }

  #find(): Int32Array | undefined {
    const words = screenWords(this.#kit);
    const version = words ? Atomics.load(words, place.version) : 0;
    if (!words || version === 0) return undefined;
    if (version !== VERSION)
      throw new Error(`the program has version ${version} of the screen and the page ${VERSION}`);
    Atomics.store(words, place.looks, looks ? 1 : 0);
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

function refresh(now: number): void {
  request = requestAnimationFrame(refresh);
  try {
    watched?.refresh(now);
  } catch (error) {
    cancelAnimationFrame(request);
    watched = undefined;
    post({ type: "failed", text: error instanceof Error ? error.message : String(error) });
  }
}

function run(): void {
  cancelAnimationFrame(request);
  if (watched && looks) request = requestAnimationFrame(refresh);
}

self.onmessage = ({ data }: MessageEvent<ToScreen>) => {
  switch (data.type) {
    case "canvas":
      try {
        painter = data.canvas ? painterFor(data.canvas) : hidden();
      } catch (error) {
        post({ type: "failed", text: error instanceof Error ? error.message : String(error) });
      }
      return;
    case "seen":
      away--;
      return;
    case "watch":
      watched = new Watched(data.kit);
      run();
      return;
    case "looks":
      looks = data.looks;
      watched?.tellLooks();
      run();
      return;
    case "leave":
      // The last picture can have come after the last refresh.
      watched?.refresh(performance.now());
      watched = undefined;
      run();
      return;
  }
};
self.postMessage({ type: "here" } satisfies Here);
