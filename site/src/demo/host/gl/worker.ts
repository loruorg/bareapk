/**
 * The worker of one OpenGL ES context. It draws a frame to its end, and in between it waits for the next block in shared memory.
 *
 * Each finished picture goes to the page in a message, because there are browsers that do not show the canvas of a worker.
 */

import type { Here } from "../hired.ts";
import { NoWebGl, Painter } from "./painter.ts";
import type { FromPainter, ToPainter } from "./shared.ts";

/** Pictures on their way to the page. With more of them a slow card gets frames faster than it draws. */
const AHEAD = 2;

let painter: Painter | undefined;
/** The same one after the browser has taken its context away. It answers until the program knows it. */
let gone: Painter | undefined;
let away = 0;
let asBytes = false;
/** Memory of pictures that the page has shown. */
const spares: ArrayBuffer[] = [];
/** The first blocks of frames that wait until the page has seen a picture. */
const waiting: number[] = [];

function tell(message: FromPainter, transfer: Transferable[] = []): void {
  self.postMessage(message, { transfer });
}

/** The app gets an error for its next frame, and then it makes another context, as on a phone. */
function lose(own: Painter): void {
  if (gone) return;
  [painter, gone] = [undefined, own];
  for (const block of waiting.splice(0)) own.lose(block);
  tell({ type: "lost" });
}

/** Draws the frames that wait. */
function work(): void {
  while (painter && away < AHEAD) {
    const block = waiting.shift();
    if (block === undefined) return;
    draw(painter, block);
  }
}

/** Gives the last frame to the page. */
function show(own: Painter): void {
  const bytes = asBytes ? own.read(spares.pop()) : undefined;
  away++;
  if (bytes) {
    tell({ type: "bytes", ...bytes }, [bytes.pixels]);
    return;
  }
  const picture = own.take();
  tell({ type: "picture", picture }, [picture]);
}

function draw(own: Painter, block: number): void {
  try {
    const end = own.draw(block);
    if (end === "lost") {
      lose(own);
      return;
    }
    if (end === "ended") {
      painter = undefined;
      tell({ type: "ended" });
      return;
    }
    show(own);
  } catch (error) {
    if (own.isLost) {
      lose(own);
      return;
    }
    painter = undefined;
    if (error instanceof NoWebGl) tell({ type: "missing" });
    else tell({ type: "failed", text: error instanceof Error ? error.message : String(error) });
  }
}

self.onmessage = ({ data }: MessageEvent<ToPainter>) => {
  switch (data.type) {
    case "start":
      if (typeof OffscreenCanvas !== "function") {
        tell({ type: "missing" });
        return;
      }
      asBytes = data.asBytes;
      painter = new Painter(data.memory, () => {
        if (painter) lose(painter);
      });
      return;
    case "port":
      data.port.onmessage = ({ data: block }: MessageEvent<number>) => {
        if (gone) {
          gone.lose(block);
          return;
        }
        waiting.push(block);
        work();
      };
      return;
    case "bytes":
      asBytes = true;
      return;
    case "seen":
      away--;
      if (data.spare) spares.push(data.spare);
      work();
  }
};
self.postMessage({ type: "here" } satisfies Here);
