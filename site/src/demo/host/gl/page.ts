/** The OpenGL surfaces of an app in the page: a canvas and a worker for each context. */

import { Hired } from "../hired.ts";
import { cardPainterFor } from "../painter.ts";
import type { Bytes, Failed, FromPainter, GlMessage, Place, ToPainter } from "./shared.ts";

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
  /** A picture is lost, and an app that stands still gives no other one. */
  redraw(): void;
}

/** One canvas and its way to show a picture. */
interface View {
  readonly canvas: HTMLCanvasElement;
  readonly takesBytes: boolean;
  /** False for a picture that is empty or of the other kind. */
  show(message: Shown): boolean;
}
type Shown = Extract<FromPainter, { type: "picture" | "bytes" }>;

interface Surface {
  view: View;
  readonly worker: Hired<ToPainter, FromPainter>;
  isSeen: boolean;
  /** Runs while the app shows a surface without a picture. */
  patience?: ReturnType<typeof setTimeout>;
}

/** Milliseconds until a visitor hears that a surface stays without a picture. */
const PATIENCE = 3000;

/** Milliseconds until a picture counts as seen when the browser gives the page no frame, because it was hidden meanwhile. */
const HIDDEN = 100;

/** Safari can come into a state in which no picture of a worker arrives. That lasts, so all later ones come as bytes too. */
let asBytes = false;

/** So many contexts in a minute may get lost. With more, the browser takes each new one away too. */
const LOSSES = 6;
const MINUTE = 60_000;

function viewOf(canvas: HTMLCanvasElement): View | undefined {
  if (!asBytes) {
    const context = canvas.getContext("bitmaprenderer");
    if (!context) return undefined;
    const show = (message: Shown) => {
      if (message.type !== "picture" || !message.picture) return false;
      context.transferFromImageBitmap(message.picture);
      return true;
    };
    return { canvas, takesBytes: false, show };
  }
  const painter = cardPainterFor(canvas, true);
  if (!painter) return undefined;
  const paint = ({ pixels, width, height }: Bytes) => {
    const all = { left: 0, top: 0, right: width, bottom: height };
    painter.paint(new Uint8Array(pixels), { address: 0, width, height, stride: 4 * width, ...all });
  };
  const show = (message: Shown) => {
    if (message.type !== "bytes") return false;
    paint(message);
    return true;
  };
  return { canvas, takesBytes: true, show };
}

/** Calls when the browser is ready for the next picture, so that a worker has the speed of the page. */
function whenSeen(next: () => void): void {
  // The timers of a hidden page are slow, and the app can wait for an answer of its next frame.
  if (document.hidden) {
    next();
    return;
  }
  const frame = requestAnimationFrame(() => {
    clearTimeout(timer);
    next();
  });
  const timer = setTimeout(() => {
    cancelAnimationFrame(frame);
    next();
  }, HIDDEN);
}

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
    surface?.view.canvas.remove();
  };

  const make = (context: number): Surface | undefined => {
    const view = viewOf(document.createElement("canvas"));
    if (!view) {
      host.fail({ type: "missing" });
      return undefined;
    }
    // It is there when the app says where.
    view.canvas.style.cssText = "position: absolute; display: none";
    screen.append(view.canvas);
    const worker = spare ?? hire();
    spare = undefined;
    const surface: Surface = { view, worker, isSeen: false };
    /** The painter needs the newest bytes again when it gets a new context, so they go back one picture later. */
    let held: ArrayBuffer | undefined;
    const answer = (message: Shown) => {
      const used = held;
      held = message.type === "bytes" ? message.pixels : undefined;
      whenSeen(() => worker.send(used ? { type: "seen", spare: used } : { type: "seen" }, used ? [used] : []));
    };
    worker.listen({
      hear(message) {
        if (message.type === "picture" || message.type === "bytes") {
          const isShown = surface.view.show(message);
          answer(message);
          if (!isShown) {
            // Another one can be on its way already.
            if (!surface.view.takesBytes) takeBytes(context, surface);
            return;
          }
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
    worker.send({ type: "start", memory, asBytes });
    surfaces.set(context, surface);
    return surface;
  };

  /** A picture has arrived empty. A canvas keeps its first way to draw for ever, so another one takes its place. */
  const takeBytes = (context: number, surface: Surface): void => {
    surface.worker.send({ type: "bytes" });
    asBytes = true;
    const old = surface.view.canvas;
    const view = viewOf(document.createElement("canvas"));
    if (!view) {
      close(context);
      host.fail({ type: "unseen" });
      return;
    }
    view.canvas.style.cssText = old.style.cssText;
    old.replaceWith(view.canvas);
    surface.view = view;
    host.redraw();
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
        put(surface.view.canvas, message.place);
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
    isComplete: () =>
      [...surfaces.values()].every(({ view, isSeen }) => isSeen || view.canvas.style.display === "none"),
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
