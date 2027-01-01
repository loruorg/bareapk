/** The worker that has the canvas. It never waits, because a canvas shows its picture only when its worker has nothing to do. */

import type { Here } from "./hired.ts";
import type { Kit } from "./shared.ts";
import { type FromShow, Show } from "./show.ts";

export type ToScreen =
  | { type: "canvas"; canvas: OffscreenCanvas }
  | { type: "watch"; kit: Kit }
  | { type: "looks"; looks: boolean }
  | { type: "leave" };

let show: Show | undefined;
const post = (message: FromShow) => self.postMessage(message);

self.onmessage = ({ data }: MessageEvent<ToScreen>) => {
  switch (data.type) {
    case "canvas":
      try {
        show = new Show(data.canvas, post);
      } catch (error) {
        post({ type: "failed", text: error instanceof Error ? error.message : String(error) });
      }
      return;
    case "watch":
      show?.watch(data.kit);
      return;
    case "looks":
      show?.look(data.looks);
      return;
    case "leave":
      show?.leave();
  }
};
self.postMessage({ type: "here" } satisfies Here);
