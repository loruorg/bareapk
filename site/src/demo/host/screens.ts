/** The canvas of the page with the pictures of a program. */

import { isWebKit } from "../../webkit.ts";
import { Hired } from "./hired.ts";
import type { ToScreen } from "./screen-worker.ts";
import type { Kit } from "./shared.ts";
import { type FromShow, type Hear, Show } from "./show.ts";

export interface Screen {
  /** Shows the pictures of this program from now on. */
  watch(kit: Kit, hear: Hear): void;
  /** Whether somebody sees the canvas. */
  look(looks: boolean): void;
  /** The program has ended. Its last picture stays. */
  leave(): void;
}

/** Its pictures come also while the page is busy. */
class InWorker implements Screen {
  readonly #worker = new Hired<ToScreen, FromShow>(
    () => new Worker(new URL("./screen-worker.ts", import.meta.url), { type: "module", name: "screen" }),
  );

  constructor(canvas: HTMLCanvasElement) {
    const own = canvas.transferControlToOffscreen();
    this.#worker.send({ type: "canvas", canvas: own }, [own]);
  }

  watch(kit: Kit, hear: Hear): void {
    this.#worker.listen({ hear, fail: (text) => hear({ type: "failed", text }) });
    this.#worker.send({ type: "watch", kit });
  }

  look(looks: boolean): void {
    this.#worker.send({ type: "looks", looks });
  }

  leave(): void {
    this.#worker.listen({ hear() {}, fail() {} });
    this.#worker.send({ type: "leave" });
  }
}

/**
 * For Safari 27. It can wait 15 seconds for an answer about a canvas that a worker draws on, and then it takes the graphics card
 * from the whole page. A canvas that the page itself draws on with WebGL needs no such answer.
 */
class InPage implements Screen {
  readonly #show: Show;
  #hear: Hear = () => {};

  constructor(canvas: HTMLCanvasElement) {
    this.#show = new Show(canvas, (message) => this.#hear(message));
  }

  watch(kit: Kit, hear: Hear): void {
    this.#hear = hear;
    this.#show.watch(kit);
  }

  look(looks: boolean): void {
    this.#show.look(looks);
  }

  leave(): void {
    this.#hear = () => {};
    this.#show.leave();
  }
}

/** A canvas keeps its first way to draw for ever, so its screen stays with it. */
const all = new WeakMap<HTMLCanvasElement, Screen>();

export function screenOf(canvas: HTMLCanvasElement): Screen {
  let screen = all.get(canvas);
  if (!screen) {
    screen = isWebKit() ? new InPage(canvas) : new InWorker(canvas);
    all.set(canvas, screen);
  }
  return screen;
}
