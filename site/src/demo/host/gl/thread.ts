/** The imports that a thread of the program calls for OpenGL ES. */

import { type Views, wholeOf } from "../memory.ts";
import type { Kit, Post } from "../shared.ts";
import type { Call } from "../wasi.ts";
import { done, head } from "./shared.ts";

export function glCalls(kit: Kit, views: Views, post: Post): Record<string, Call> {
  const ports = new Map<number, MessagePort>();
  /** The last block of each context. The program keeps it until it sends the next one. */
  const last = new Map<number, number>();
  /** The contexts of blocks. The program uses the same few places again. */
  const owners = new Map<number, number>();
  let words: Int32Array = new Int32Array(kit.memory.buffer);
  const at = (address: number): number => {
    const index = address >>> 2;
    if (index >= words.length) words = new Int32Array(wholeOf(kit.memory));
    return index;
  };
  const open = (context: number): MessagePort => {
    const { port1, port2 } = new MessageChannel();
    post({ type: "gl", message: { type: "open", context, port: port2 } }, [port2]);
    ports.set(context, port1);
    return port1;
  };

  const isLost = (block: number): boolean => Atomics.load(words, at(block) + head.done) === done.lost;
  /** The program gets an error as on a phone, and the app makes another context. */
  const leave = (context: number): number => {
    post({ type: "gl", message: { type: "left", context } });
    ports.get(context)?.close();
    ports.delete(context);
    last.delete(context);
    for (const [block, owner] of owners) if (owner === context) owners.delete(block);
    return 0;
  };

  return {
    /** Starts a block. In the middle of a frame, the other side waits for its address in the block before it. */
    gl_send: (context: number, block: number, before: number): number => {
      if (!kit.hasGl) {
        post({ type: "gl", message: { type: "missing" } });
        return 0;
      }
      const previous = last.get(context);
      if (previous !== undefined && isLost(previous)) return leave(context);
      last.set(context, block);
      owners.set(block, context);
      if (before === 0) {
        (ports.get(context) ?? open(context)).postMessage(block >>> 0);
      } else {
        const next = at(before) + head.next;
        if (Atomics.compareExchange(words, next, 0, block) !== 0) return leave(context);
        Atomics.notify(words, next);
      }
      return 1;
    },

    /**
     * Waits without an end: the other side writes answers into the memory of the caller, which must stay as it is until then. When
     * that side breaks, the page ends the whole program.
     */
    gl_wait: (block: number): number => {
      Atomics.wait(words, at(block) + head.done, done.open);
      if (!isLost(block)) return 1;
      const context = owners.get(block);
      return context === undefined ? 0 : leave(context);
    },

    gl_lacks: (text: number, length: number): void => {
      post({ type: "gl", message: { type: "lacks", what: views.text(text, length) } });
    },

    /** The place is in parts of the screen. A picture without a size is hidden. */
    gl_place: (context: number, left: number, top: number, width: number, height: number): void => {
      if (!kit.hasGl) return;
      const place = width > 0 && height > 0 ? { left, top, width, height } : undefined;
      post({ type: "gl", message: { type: "place", context, place } });
    },
  };
}
