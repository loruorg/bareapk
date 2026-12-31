/** The OpenGL surfaces of an app in the page: a canvas and a worker for each context. */

import type { Failed, FromPainter, GlMessage, Place, ToPainter } from "./shared.ts";

export interface GlPage {
  hear(message: Exclude<GlMessage, { type: "missing" | "lacks" }>): void;
  /** The size of the screen of the app. It can have another shape than the page has for it, and then it lies in the middle. */
  shape(width: number, height: number): void;
  /** Ends all workers and takes the canvases out of the page. */
  stop(): void;
}

interface Surface {
  readonly canvas: HTMLCanvasElement;
  readonly worker: Worker;
}

/** Shows what apps draw with OpenGL inside of `under`, an element with the size of the screen that lies below it. */
export function openGl(under: HTMLElement, memory: WebAssembly.Memory, fail: (why: Failed) => void): GlPage {
  const surfaces = new Map<number, Surface>();
  const room = document.createElement("div");
  room.style.cssText = "position: absolute; inset: 0; container-type: size; display: grid; place-items: center";
  const screen = document.createElement("div");
  screen.style.cssText = "position: relative; width: 100%; height: 100%";
  room.append(screen);
  under.append(room);

  const hire = () => new Worker(new URL("./worker.ts", import.meta.url), { type: "module", name: "opengl" });
  // Its script comes while the app starts, so the first context does not wait for it.
  let spare: Worker | undefined = hire();

  const close = (context: number): void => {
    const surface = surfaces.get(context);
    surfaces.delete(context);
    surface?.worker.terminate();
    surface?.canvas.remove();
  };

  const make = (context: number): Surface | undefined => {
    const canvas = document.createElement("canvas");
    if (!("transferControlToOffscreen" in canvas)) {
      fail({ type: "missing" });
      return undefined;
    }
    // It is there when the app says where.
    canvas.style.cssText = "position: absolute; display: none";
    screen.append(canvas);
    const worker = spare ?? hire();
    spare = undefined;
    worker.onmessage = ({ data }: MessageEvent<FromPainter>) => {
      close(context);
      if (data.type !== "ended") fail(data);
    };
    worker.onerror = (event) => {
      close(context);
      fail({ type: "failed", text: event.message || "the script for OpenGL did not load" });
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
  };

  return {
    hear(message) {
      const surface = surfaces.get(message.context);
      if (message.type === "place") {
        if (surface) put(surface.canvas, message.place);
        return;
      }
      const { worker } = surface ?? make(message.context) ?? {};
      worker?.postMessage({ type: "port", port: message.port } satisfies ToPainter, [message.port]);
    },
    shape(width, height) {
      screen.style.height = "auto";
      screen.style.aspectRatio = `${width} / ${height}`;
      screen.style.width = `min(100cqw, 100cqh * ${width / height})`;
    },
    stop() {
      for (const context of [...surfaces.keys()]) close(context);
      spare?.terminate();
      spare = undefined;
      room.remove();
    },
  };
}
