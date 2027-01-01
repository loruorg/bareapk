/** What the page and the threads of the program share. A thread that waits sees no messages, so all of it is in shared memory. */

import type { GlMessage } from "./gl/shared.ts";

/** Places in the shared words. */
export const word = {
  /** Threads that wait for a worker, as a count that a worker takes from. */
  waiting: 0,
  /** Guards the queue of threads. */
  queueLock: 1,
  queueStart: 2,
  queueEnd: 3,
  /**
   * Workers without a thread, less the threads that still need one. A thread takes from it when it is made, not when a worker
   * has it, so nobody counts on a worker that is taken already. Below zero there are not enough workers.
   */
  free: 4,
  /** Number of the last thread. */
  lastThread: 5,
  /** Turn of the next message to the page. Messages of several workers can overtake each other on the way. */
  turn: 6,
  /** Bytes that the page has put into the ring, and bytes that the program has taken. */
  written: 7,
  taken: 8,
  /** Where the words of the screen are in linear memory. 0 until the program has said it. */
  screen: 9,
  /** Nothing ever changes here. A wait on it is a pause. */
  still: 10,
  /** Workers that have begun, busy or not. */
  begun: 11,
  /** The state of the memory: `untouched`, `filling` or `ready`. */
  memory: 12,
  /** Two words for each thread in the queue. */
  queue: 16,
  /** The state of each file. */
  files: 16 + 2 * 256,
} as const;

export const QUEUE = 256;

/** States of a file. */
export const absent = 0;
export const asked = 1;
export const here = 2;
export const lost = 3;

export interface HostFile {
  readonly name: string;
  readonly size: number;
  /** Filled when the program reads the file for the first time, or before. */
  readonly data: SharedArrayBuffer;
}

/** Everything that a worker needs. It is sent once, before the worker has a thread. */
export interface Kit {
  readonly module: WebAssembly.Module;
  readonly memory: WebAssembly.Memory;
  readonly words: SharedArrayBuffer;
  /** Messages for the program: a length of four bytes, then the text. */
  readonly ring: SharedArrayBuffer;
  readonly files: readonly HostFile[];
  readonly args: readonly string[];
  readonly environment: readonly string[];
  /** The start of the clock that only goes forward, in milliseconds since 1970. */
  readonly start: number;
  /** Whether the program may write files outside of its memory. */
  readonly takesFiles: boolean;
  /** Whether the page draws what apps ask of OpenGL. */
  readonly hasGl: boolean;
  /** How many threads of the program may share one piece of work. */
  readonly processors: number;
}

/** Messages of a worker to the page. Those with a turn have an order between workers. */
export type FromThread =
  | { type: "tell"; turn: number; text: string; payload: Uint8Array }
  | { type: "output"; turn: number; stream: 1 | 2; bytes: Uint8Array }
  | { type: "write"; turn: number; name: string; at: number; bytes: Uint8Array }
  /** More threads than workers. */
  | { type: "grow" }
  /** The program begins to play the ring at this place, or ends that with 0. */
  | { type: "sound"; turn: number; at: number }
  /** A file that is not here yet. */
  | { type: "load"; file: number }
  /** Something for the OpenGL surfaces of the page. */
  | { type: "gl"; message: GlMessage }
  | { type: "exit"; turn: number; code: number }
  | { type: "crash"; turn: number; text: string };

export type Post = (message: FromThread, transfer?: Transferable[]) => void;

export function wordsFor(files: number): SharedArrayBuffer {
  return new SharedArrayBuffer(4 * (word.files + files));
}

export function lock(words: Int32Array, at: number): void {
  while (Atomics.compareExchange(words, at, 0, 1) !== 0) Atomics.wait(words, at, 1);
}

export function unlock(words: Int32Array, at: number): void {
  Atomics.store(words, at, 0);
  Atomics.notify(words, at, 1);
}
