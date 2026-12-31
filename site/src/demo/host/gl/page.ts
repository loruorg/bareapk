/** The OpenGL surfaces of an app in the page: a canvas and a worker for each context. */

import type { FromPainter, GlMessage, Place, ToPainter } from "./shared.ts";

export interface GlPage {
  hear(message: GlMessage): void;
  /** Ends all workers and takes the canvases out of the page. */
  stop(): void;
}

interface Surface {
  readonly canvas: HTMLCanvasElement;
  readonly worker: Worker;
}

/** Whether a worker of this browser can draw with WebGL 2. */
export function hasWebGl(): boolean {
  if (typeof OffscreenCanvas !== "function") return false;
  try {
    const gl = new OffscreenCanvas(1, 1).getContext("webgl2");
    gl?.getExtension("WEBGL_lose_context")?.loseContext();
    return gl !== null;
  } catch {
    return false;
  }
}

/** Shows what apps draw with OpenGL inside of `under`, an element with the size of the screen that lies below it. */
export function openGl(under: HTMLElement, memory: WebAssembly.Memory, fail: (text: string) => void): GlPage {
  const surfaces = new Map<number, Surface>();

  const close = (context: number): void => {
    const surface = surfaces.get(context);
    surfaces.delete(context);
    surface?.worker.terminate();
    surface?.canvas.remove();
  };

  const make = (context: number): Surface => {
    const canvas = document.createElement("canvas");
    // It is there when the app says where.
    canvas.style.cssText = "position: absolute; display: none";
    under.append(canvas);
    const worker = new Worker(new URL("./worker.ts", import.meta.url), { type: "module", name: "opengl" });
    worker.onmessage = ({ data }: MessageEvent<FromPainter>) => {
      close(context);
      if (data.type === "failed") fail(data.text);
    };
    worker.onerror = (event) => {
      close(context);
      fail(event.message || "the script for OpenGL did not load");
    };
    const own = canvas.transferControlToOffscreen();
    worker.postMessage({ type: "start", canvas: own, memory } satisfies ToPainter, [own]);
    const surface = { canvas, worker };
    surfaces.set(context, surface);
    return surface;
  };

  const put = ({ style }: HTMLCanvasElement, place: Place | undefined): void => {
    style.display = place ? "block" : "none";
    if (!place) return;
    const part = (value: number) => `${value * 100}%`;
    style.left = part(place.left);
    style.top = part(place.top);
    style.width = part(place.width);
    style.height = part(place.height);
    style.opacity = String(place.opacity);
  };

  return {
    hear(message) {
      const surface = surfaces.get(message.context);
      if (message.type === "place") {
        if (surface) put(surface.canvas, message.place);
        return;
      }
      const { worker } = surface ?? make(message.context);
      worker.postMessage({ type: "port", port: message.port } satisfies ToPainter, [message.port]);
    },
    stop() {
      for (const context of [...surfaces.keys()]) close(context);
    },
  };
}
