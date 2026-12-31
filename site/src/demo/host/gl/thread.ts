/** The imports that a thread of the program calls for OpenGL ES. */

import { type Views, wholeOf } from "../memory.ts";
import type { Kit, Post } from "../shared.ts";
import type { Call } from "../wasi.ts";
import { head } from "./shared.ts";

export function glCalls(kit: Kit, views: Views, post: Post): Record<string, Call> {
  const ports = new Map<number, MessagePort>();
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

  return {
    /** Starts a block. In the middle of a frame, the other side waits for its address in the block before it. */
    gl_send: (context: number, block: number, before: number): number => {
      if (!kit.hasGl) {
        post({ type: "gl", message: { type: "missing" } });
        return 0;
      }
      if (before === 0) {
        (ports.get(context) ?? open(context)).postMessage(block >>> 0);
      } else {
        const next = at(before) + head.next;
        Atomics.store(words, next, block);
        Atomics.notify(words, next);
      }
      return 1;
    },

    /**
     * Waits without an end: the other side writes answers into the memory of the caller, which must stay as it is until then. When
     * that side breaks, the page ends the whole program.
     */
    gl_wait: (block: number): number => {
      const done = at(block) + head.done;
      Atomics.wait(words, done, 0);
      return 1;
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
