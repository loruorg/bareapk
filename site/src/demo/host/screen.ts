/**
 * The pictures of the program. It has three buffers: one is its own, one belongs to who shows them, one is in the middle. Both
 * sides exchange theirs for the one in the middle, so nobody waits and no picture is torn.
 */

import { wholeOf } from "./memory.ts";
import { type Kit, word } from "./shared.ts";

/** Places in the words of the screen. */
export const place = { version: 0, count: 1, middle: 2, looks: 3, interval: 4, beat: 6, buffers: 16 } as const;
/** In `middle`: the picture there was not taken yet. */
export const FRESH = 4;
export const BUFFER_WORDS = 8;
/** The version of these words that this file knows. */
export const VERSION = 1;

export interface Buffer {
  /** Where the pixels are: RGBA, premultiplied, rows from the top. */
  address: number;
  width: number;
  height: number;
  stride: number;
  /** What differs from the picture that was taken before. */
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/** Reads the words of one buffer. `words` begins at the screen. */
export function buffer(words: Int32Array, number: number): Buffer {
  const at = place.buffers + number * BUFFER_WORDS;
  const [address = 0, width = 0, height = 0, stride = 0, left = 0, top = 0, right = 0, bottom = 0] = words.subarray(
    at,
    at + BUFFER_WORDS,
  );
  return { address: address >>> 0, width, height, stride, left, top, right, bottom };
}

/** The words of the screen, once the program has told where they are. */
export function screenWords(kit: Kit): Int32Array | undefined {
  const at = Atomics.load(new Int32Array(kit.words), word.screen) >>> 0;
  return at === 0 ? undefined : new Int32Array(wholeOf(kit.memory), at, place.buffers + 3 * BUFFER_WORDS);
}

/** A copy of the newest picture, for places where nobody takes them. Its rows have no gaps. */
export function lastPicture(
  kit: Kit,
): { width: number; height: number; count: number; pixels: Uint8Array } | undefined {
  const words = screenWords(kit);
  const count = words ? Atomics.load(words, place.count) : 0;
  if (!words || count === 0) return undefined;
  const { address, width, height, stride } = buffer(words, Atomics.load(words, place.middle) & 3);
  const memory = wholeOf(kit.memory);
  const pixels = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y++) {
    pixels.set(new Uint8Array(memory, address + y * stride, width * 4), y * width * 4);
  }
  return { width, height, count, pixels };
}
