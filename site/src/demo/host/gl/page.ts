/** The OpenGL surfaces of an app in the page: a canvas and a worker for each context. */

import { Hired } from "../hired.ts";
import type { Failed, FromPainter, GlMessage, Place, ToPainter } from "./shared.ts";

export interface GlPage {
  hear(message: Exclude<GlMessage, { type: "missing" | "lacks" }>): void;
  /** Whether each surface that the app shows has a picture. */
  isComplete(): boolean;
  /** The size of the screen of the app. It can have another shape than the page has for it, and then it lies in the middle. */
  shape(width: number, height: number): void;
  /** Ends all workers and takes the canvases out of the page. */
  stop(): void;
}

export interface GlHost {
  /** Nothing more comes from a surface. */
  fail(why: Failed): void;
  /** The first picture of a surface is there. */
  seen(): void;
}

interface Surface {
  readonly canvas: HTMLCanvasElement;
  readonly worker: Hired<ToPainter, FromPainter>;
  isSeen: boolean;
  /** Runs while the app shows a surface without a picture. */
  patience?: ReturnType<typeof setTimeout>;
}

/** Milliseconds until a visitor hears that a surface stays without a picture. */
const PATIENCE = 3000;
/** Milliseconds until a picture counts as seen when the browser gives the page no frame, because it was hidden meanwhile. */
const HIDDEN = 100;

/** So many contexts in a minute may get lost. With more, the browser takes each new one away too. */
const LOSSES = 6;
const MINUTE = 60_000;

/** Shows what apps draw with OpenGL inside of `under`, an element with the size of the screen that lies below it. */
export function openGl(under: HTMLElement, memory: WebAssembly.Memory, host: GlHost): GlPage {
  const surfaces = new Map<number, Surface>();
  /** Surfaces without a context. Their last picture stays until another one has its first. */
  const left = new Set<number>();
  let losses: number[] = [];
  let hasSeen = false;
  const room = document.createElement("div");
  room.style.cssText = "position: absolute; inset: 0; container-type: size; display: grid; place-items: center";
  const screen = document.createElement("div");
  screen.style.cssText = "position: relative; width: 100%; height: 100%";
  room.append(screen);
  under.append(room);

  const hire = () =>
    new Hired<ToPainter, FromPainter>(
      () => new Worker(new URL("./worker.ts", import.meta.url), { type: "module", name: "opengl" }),
    );
  // Its script comes while the app starts, so the first context does not wait for it.
  let spare: Surface["worker"] | undefined = hire();

  const close = (context: number): void => {
    const surface = surfaces.get(context);
    surfaces.delete(context);
    left.delete(context);
    clearTimeout(surface?.patience);
    surface?.worker.end();
    surface?.canvas.remove();
  };

  const make = (context: number): Surface | undefined => {
    const canvas = document.createElement("canvas");
    const show = canvas.getContext("bitmaprenderer");
    if (!show) {
      host.fail({ type: "missing" });
      return undefined;
    }
    // It is there when the app says where.
    canvas.style.cssText = "position: absolute; display: none";
    screen.append(canvas);
    const worker = spare ?? hire();
    spare = undefined;
    const surface: Surface = { canvas, worker, isSeen: false };
    worker.listen({
      hear(message) {
        if (message.type === "picture") {
          show.transferFromImageBitmap(message.picture);
          answer(worker);
          clearTimeout(surface.patience);
          if (surface.isSeen) return;
          surface.isSeen = hasSeen = true;
          for (const old of left) close(old);
          host.seen();
          return;
        }
        if (message.type === "lost") {
          const now = performance.now();
          losses = [...losses.filter((at) => now - at < MINUTE), now];
          if (losses.length >= LOSSES) host.fail({ type: "failed", text: "the browser takes the graphics card away" });
          return;
        }
        close(context);
        if (message.type !== "ended") host.fail(message);
      },
      fail(text) {
        close(context);
        host.fail({ type: "failed", text });
      },
    });
    worker.send({ type: "start", memory });
    surfaces.set(context, surface);
    return surface;
  };

  /** Tells the worker of a picture when the browser is ready for the next one, so the worker has the speed of the page. */
  const answer = (worker: Surface["worker"]): void => {
    // The timers of a hidden page are slow, and the app can wait for an answer of its next frame.
    if (document.hidden) {
      worker.send({ type: "seen" });
      return;
    }
    const frame = requestAnimationFrame(() => {
      clearTimeout(timer);
      worker.send({ type: "seen" });
    });
    const timer = setTimeout(() => {
      cancelAnimationFrame(frame);
      worker.send({ type: "seen" });
    }, HIDDEN);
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
        if (!surface) return;
        put(surface.canvas, message.place);
        // A place comes only after the app has shown its first frame.
        if (message.place && !hasSeen)
          surface.patience ??= setTimeout(() => {
            close(message.context);
            host.fail({ type: "unseen" });
          }, PATIENCE);
        return;
      }
      if (message.type === "left") {
        surface?.worker.end();
        if (surface) left.add(message.context);
        return;
      }
      const { worker } = surface ?? make(message.context) ?? {};
      worker?.send({ type: "port", port: message.port }, [message.port]);
    },
    isComplete: () => [...surfaces.values()].every(({ canvas, isSeen }) => isSeen || canvas.style.display === "none"),
    shape(width, height) {
      screen.style.height = "auto";
      screen.style.aspectRatio = `${width} / ${height}`;
      screen.style.width = `min(100cqw, 100cqh * ${width / height})`;
    },
    stop() {
      for (const context of [...surfaces.keys()]) close(context);
      spare?.end();
      spare = undefined;
      room.remove();
    },
  };
}
