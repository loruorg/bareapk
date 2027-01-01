/** Runs the calls of one OpenGL ES context with WebGL 2. */

import { Call } from "./call.ts";
import { type Handler, handlers } from "./functions.ts";
import { type Bytes, CLOSED, done, head } from "./shared.ts";
import { State } from "./state.ts";

/** The browser has no WebGL 2 for this worker. */
export class NoWebGl extends Error {}

/** What a block has left behind. */
type After = "open" | "shown" | "ended";
/** How a frame has ended. */
export type Drawn = Exclude<After, "open"> | "lost";

export class Painter {
  /** Nobody sees it. Its pictures go to the page one by one. */
  readonly #canvas = new OffscreenCanvas(1, 1);
  readonly #call: Call;
  #names: string[] = [];
  #state: State | undefined;
  #run: (Handler | undefined)[] = [];
  /** The size of the next frame. A canvas forgets its picture with a new size, so it gets that after the picture has left. */
  #size: { width: number; height: number } | undefined;
  #after: After = "open";

  /** `lost` hears that the browser has taken the context away. */
  constructor(memory: WebAssembly.Memory, lost: () => void) {
    this.#call = new Call(memory);
    this.#canvas.addEventListener("webglcontextlost", lost);
  }

  /** Whether the browser has taken the context away. The event for that comes only when the worker has nothing to do. */
  get isLost(): boolean {
    return this.#state?.gl.isContextLost() ?? false;
  }

  /**
   * Answers a block of a context that is gone, and those behind it in the same frame. After its answer a block belongs to the
   * program again, so the way to the next one is closed before that.
   */
  lose(first: number): void {
    for (let block = first; block !== 0; ) {
      const start = block >>> 2;
      const words = this.#call.words(block + 4 * head.calls);
      const next = Atomics.compareExchange(words, start + head.next, 0, CLOSED) >>> 0;
      Atomics.store(words, start + head.done, done.lost);
      Atomics.notify(words, start + head.done);
      block = next;
    }
  }

  /** Takes the picture of the last frame out of the canvas. */
  take(): ImageBitmap {
    return this.#canvas.transferToImageBitmap();
  }

  /** Reads the last frame, into the memory of an older one if that fits. The app finds its settings as they were. */
  read(spare: ArrayBuffer | undefined): Bytes | undefined {
    const gl = this.#state?.gl;
    if (!gl) return undefined;
    const { width, height } = this.#canvas;
    const size = 4 * width * height;
    const pixels = spare?.byteLength === size ? spare : new ArrayBuffer(size);
    const [frame, buffer] = [gl.READ_FRAMEBUFFER_BINDING, gl.PIXEL_PACK_BUFFER_BINDING].map((n) => gl.getParameter(n));
    const rules = [gl.PACK_ROW_LENGTH, gl.PACK_SKIP_PIXELS, gl.PACK_SKIP_ROWS].map((n) => [n, gl.getParameter(n)]);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null);
    gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
    for (const [name] of rules) gl.pixelStorei(name, 0);
    gl.readPixels(0, 0, width, height, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(pixels));
    for (const [name, value] of rules) gl.pixelStorei(name, value);
    gl.bindBuffer(gl.PIXEL_PACK_BUFFER, buffer);
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, frame);
    return { pixels, width, height };
  }

  /** Runs a block and those behind it, up to the end of the frame. */
  draw(first: number): Drawn {
    let block = first;
    for (;;) {
      try {
        this.#runBlock(block);
      } catch (error) {
        // Without a context, the browser answers with nothing where the calls need an object.
        if (!this.isLost) throw error;
      }
      if (this.isLost && this.#after !== "ended") {
        this.lose(block);
        return "lost";
      }
      this.#finish(block);
      if (this.#after !== "open") return this.#after;
      const next = (block >>> 2) + head.next;
      const words = this.#call.words(block + 4 * head.calls);
      Atomics.wait(words, next, 0);
      block = Atomics.load(words, next) >>> 0;
    }
  }

  #runBlock(block: number): void {
    const call = this.#call;
    const start = block >>> 2;
    const count = call.words(block + 4 * head.calls)[start + head.words] ?? 0;
    const words = call.words(block + 4 * count);
    this.#after = "open";
    this.#resize();
    let result = 0;
    for (let at = start + head.calls; at < start + count; ) {
      call.at = at;
      const number = call.int();
      at += call.int();
      result = this.#one(number, call);
    }
    words[start + head.result] = result;
    words[start + head.result + 1] = result < 0 ? -1 : 0;
  }

  #finish(block: number): void {
    const words = this.#call.words(block + 4 * head.calls);
    Atomics.store(words, (block >>> 2) + head.done, done.drawn);
    Atomics.notify(words, (block >>> 2) + head.done);
  }

  /** The first function has the number 0 for ever, and tells the names of all. */
  #one(number: number, call: Call): number {
    if (number === 0) {
      this.#names = call.text().split("\n");
      return 0;
    }
    const [name = ""] = (this.#names[number] ?? "").split(" ");
    switch (name) {
      case "createContext":
        return this.#create(call);
      case "destroyContext":
        this.#state?.gl.getExtension("WEBGL_lose_context")?.loseContext();
        this.#after = "ended";
        return 0;
      case "setSize":
        this.#size = { width: call.int(), height: call.int() };
        this.#resize();
        return 0;
      case "showFrame":
        this.#size = { width: call.int(), height: call.int() };
        this.#after = "shown";
        if (this.#state) this.#state.waits = 0;
        return 0;
    }
    const run = this.#run[number];
    if (!run) throw new Error(`the call ${name || number} has no function in this page`);
    const result = run(call);
    return typeof result === "number" ? result : Number(result === true);
  }

  #create(call: Call): number {
    call.int();
    const [alpha, depth, stencil, samples] = [call.int(), call.int(), call.int(), call.int()];
    const gl = this.#canvas.getContext("webgl2", {
      alpha: alpha > 0,
      depth: depth > 0,
      stencil: stencil > 0,
      antialias: samples > 1,
      powerPreference: "high-performance",
    });
    // The page ends the app, so the app gets no answer. It would tell of a crash.
    if (!gl) throw new NoWebGl();
    this.#state = new State(gl);
    this.#run = this.#names.map((line) => handlers(this.#state as State, line));
    return 1;
  }

  #resize(): void {
    const size = this.#size;
    this.#size = undefined;
    if (!size || (size.width === this.#canvas.width && size.height === this.#canvas.height)) return;
    this.#canvas.width = Math.max(size.width, 1);
    this.#canvas.height = Math.max(size.height, 1);
  }
}
