/** What the program asks of its page: messages and the files that were downloaded. */

import type { Views } from "./memory.ts";
import { take } from "./ring.ts";
import { absent, asked, here, type Kit, lost, type Post, word } from "./shared.ts";
import type { Call } from "./wasi.ts";

export function calls(kit: Kit, views: Views, post: Post): Record<string, Call> {
  const words = new Int32Array(kit.words);
  const ring = new Uint8Array(kit.ring);
  const turn = () => Atomics.add(words, word.turn, 1);
  const names = new Map(kit.files.map((file, i) => [file.name, i]));
  const list = new TextEncoder().encode(kit.files.map((file) => file.name).join("\n"));
  const find = (name: number, length: number) => names.get(views.text(name, length));

  /** Waits until the page has the file. */
  const load = (index: number): boolean => {
    const state = word.files + index;
    for (;;) {
      if (Atomics.compareExchange(words, state, absent, asked) === absent) post({ type: "load", file: index });
      Atomics.wait(words, state, asked);
      const now = Atomics.load(words, state);
      // The page gives a file back when it wanted it before the program and did not get it.
      if (now === here || now === lost) return now === here;
    }
  };

  return {
    take: (at: number, room: number, timeout: number) =>
      take(words, ring, (count) => views.bytes(at, count), room >>> 0, timeout),

    tell: (at: number, count: number, payload: number, size: number) => {
      const text = views.text(at, count);
      post({ type: "tell", turn: turn(), text, payload: views.bytes(payload, size).slice() });
    },

    sound: (at: number) => post({ type: "sound", turn: turn(), at: at >>> 0 }),

    /** The standard library says 1 on this target. */
    processors: () => navigator.hardwareConcurrency,

    file_list: (at: number, room: number) => {
      if (list.length > room >>> 0) return -list.length;
      views.bytes(at, list.length).set(list);
      return list.length;
    },

    file_size: (name: number, length: number) => {
      const index = find(name, length);
      return BigInt(index === undefined ? -1 : (kit.files[index]?.size ?? -1));
    },

    file_read: (name: number, length: number, offset: bigint, at: number, count: number) => {
      const index = find(name, length);
      const file = index === undefined ? undefined : kit.files[index];
      if (index === undefined || !file) return -1n;
      if (Atomics.load(words, word.files + index) !== here && !load(index)) return -1n;
      const start = Math.min(Number(offset), file.size);
      const bytes = new Uint8Array(file.data, start, Math.min(count >>> 0, file.size - start));
      views.bytes(at, bytes.length).set(bytes);
      return BigInt(bytes.length);
    },

    file_write: (name: number, length: number, offset: bigint, at: number, count: number) => {
      if (!kit.takesFiles) return -1n;
      const bytes = views.bytes(at, count).slice();
      post({ type: "write", turn: turn(), name: views.text(name, length), at: Number(offset), bytes });
      return BigInt(bytes.length);
    },
  };
}
