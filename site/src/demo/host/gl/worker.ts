/**
 * The worker of one OpenGL ES context. The browser shows the canvas when this worker has nothing more to do, so it goes back to
 * its messages only at the end of a frame. In between it waits for the next block in shared memory.
 */

import type { Here } from "../hired.ts";
import { NoWebGl, Painter } from "./painter.ts";
import type { FromPainter, ToPainter } from "./shared.ts";

let painter: Painter | undefined;

function tell(message: FromPainter): void {
  self.postMessage(message);
}

function draw(block: number): void {
  if (!painter) return;
  try {
    if (painter.draw(block) === "ended") {
      painter = undefined;
      tell({ type: "ended" });
    }
  } catch (error) {
    painter = undefined;
    if (error instanceof NoWebGl) tell({ type: "missing" });
    else tell({ type: "failed", text: error instanceof Error ? error.message : String(error) });
  }
}

self.onmessage = ({ data }: MessageEvent<ToPainter>) => {
  if (data.type === "start") {
    painter = new Painter(data.canvas, data.memory);
    data.canvas.addEventListener("webglcontextlost", () => tell({ type: "failed", text: "the graphics card is gone" }));
    return;
  }
  data.port.onmessage = ({ data: block }: MessageEvent<number>) => draw(block);
};
self.postMessage({ type: "here" } satisfies Here);
