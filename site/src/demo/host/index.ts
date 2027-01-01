/** The engine in the page: loads the program and an app, runs them in workers, and shows the pictures on a canvas. */

import { isWebKit } from "../../webkit.ts";
import { type App, type End, type Engine, EngineError, type Missing, type Options, type Session } from "../engine.ts";
import { checkApk } from "./apk.ts";
import { atOnce, download, type Parts } from "./download.ts";
import { crashOf, errorOf, type Failure, stopped } from "./ends.ts";
import type { Area, Field } from "./field.ts";
import { type GlPage, openGl } from "./gl/page.ts";
import type { Failed } from "./gl/shared.ts";
import { broken, Hired } from "./hired.ts";
import { listen } from "./input.ts";
import { type Hand, Machine, type MachineEnd, type MachineFile } from "./machine.ts";
import type { Size } from "./place.ts";
import type { FromScreen, ToScreen } from "./screen-worker.ts";
import { whenSeen } from "./seen.ts";
import type { FromThread, Kit } from "./shared.ts";
import { Sound } from "./sound.ts";

/** `hello` has 13 threads at rest. More workers come when an app wants them. */
const WORKERS = 14;
/** Pixels of the app for each pixel of the page. More of them cost memory and nobody sees them. */
const MOST_SCALE = 2;
/** Dots per inch of a screen with one pixel for each unit of Android. */
const BASE_DENSITY = 160;
/** The app lays itself out again after a new size, so it gets the last one only. */
const SIZE_REST = 150;
/** Steps that the progress of a start has. */
const STEPS = 3;
/** Seconds after which a start without any word from the program has failed. On a computer an app is not silent for one. */
const SILENCE = 30;

type FromSession =
  | { type: "ready" }
  | { type: "refused"; failure: Failure }
  | { type: "answer"; id: number; body: { Ok: Record<string, unknown> } | { Err: Failure } }
  | { type: "happened"; event: { event: string } & Record<string, unknown> };

/** What a screen tells of itself. Its pictures go to the canvas. */
type Told = Exclude<FromScreen, { type: "picture" }>;

/** Shows the pictures of one canvas element. A canvas keeps its first way to draw for ever, so this stays with it. */
class Screen {
  static readonly #all = new WeakMap<HTMLCanvasElement, Screen>();
  readonly #worker = new Hired<ToScreen, FromScreen>(
    () => new Worker(new URL("./screen-worker.ts", import.meta.url), { type: "module", name: "screen" }),
  );

  static of(canvas: HTMLCanvasElement): Screen {
    let screen = Screen.#all.get(canvas);
    if (!screen) {
      screen = new Screen(canvas);
      Screen.#all.set(canvas, screen);
    }
    return screen;
  }

  /**
   * For Safari 27, which can wait 15 seconds for an answer about a canvas that a worker draws on. After that it takes the
   * graphics card from the whole page.
   */
  readonly #show: ImageBitmapRenderingContext | undefined;

  private constructor(canvas: HTMLCanvasElement) {
    this.#show = (isWebKit() && canvas.getContext("bitmaprenderer")) || undefined;
    if (this.#show) {
      this.#worker.send({ type: "canvas" });
    } else {
      const own = canvas.transferControlToOffscreen();
      this.#worker.send({ type: "canvas", canvas: own }, [own]);
    }
  }

  watch(kit: Kit, hear: (message: Told) => void): void {
    this.#listen(hear);
    this.#worker.send({ type: "watch", kit });
  }

  #listen(hear: (message: Told) => void): void {
    this.#worker.listen({
      hear: (message) => {
        if (message.type !== "picture") {
          hear(message);
          return;
        }
        this.#put(message.picture);
        whenSeen(() => this.#worker.send({ type: "seen" }));
      },
      fail: (text) => hear({ type: "failed", text }),
    });
  }

  /** The canvas has the shape of its picture, and its style says where that is. */
  #put(picture: ImageBitmap): void {
    const canvas = this.#show?.canvas;
    if (!(canvas instanceof HTMLCanvasElement)) return;
    if (canvas.width !== picture.width || canvas.height !== picture.height) {
      canvas.width = picture.width;
      canvas.height = picture.height;
    }
    this.#show?.transferFromImageBitmap(picture);
  }

  look(looks: boolean): void {
    this.#worker.send({ type: "looks", looks });
  }

  leave(): void {
    this.#listen(() => {});
    this.#worker.send({ type: "leave" });
  }
}

/** Shapes of the pointer that have another name in the browser. */
const cursors: Readonly<Record<string, string>> = {
  hidden: "none",
  context_menu: "context-menu",
  hand: "pointer",
  help: "help",
  wait: "wait",
  cell: "cell",
  cross: "crosshair",
  text: "text",
  vertical_text: "vertical-text",
  alias: "alias",
  copy: "copy",
  no_drop: "no-drop",
  all_scroll: "all-scroll",
  left_right: "ew-resize",
  up_down: "ns-resize",
  top_right: "nesw-resize",
  top_left: "nwse-resize",
  zoom_in: "zoom-in",
  zoom_out: "zoom-out",
  grab: "grab",
  grabbing: "grabbing",
};

function scaleNow(): number {
  return Math.min(Math.max(devicePixelRatio, 1), MOST_SCALE);
}

function displayOf(canvas: HTMLCanvasElement) {
  const scale = scaleNow();
  return {
    width: Math.max(Math.round(canvas.clientWidth * scale), 1),
    height: Math.max(Math.round(canvas.clientHeight * scale), 1),
    density: Math.round(BASE_DENSITY * scale),
  };
}

/** Workers that begin with the click, so that they wait for the program and not the program for them. */
class Crew {
  readonly #idle: Hired<Kit, FromThread>[] = [];

  constructor(count: number) {
    for (let i = 0; i < count; i++) this.#idle.push(Crew.#hire());
  }

  static #hire(): Hired<Kit, FromThread> {
    return new Hired(
      () => new Worker(new URL("./page-worker.ts", import.meta.url), { type: "module", name: "thread" }),
    );
  }

  hand(hear: (message: FromThread) => void, fail: (text: string) => void): Hand {
    const worker = this.#idle.shift() ?? Crew.#hire();
    worker.listen({ hear, fail });
    return { start: (kit) => worker.send(kit), end: () => worker.end() };
  }

  /** Ends those that have no program. */
  end(): void {
    for (const worker of this.#idle.splice(0)) worker.end();
  }
}

class Running implements Session {
  app: App = { label: "", package: "", version: "" };
  readonly ended: Promise<End>;
  readonly first: Promise<void>;
  readonly #machine: Machine;
  readonly #screen: Screen;
  readonly #gl: GlPage;
  readonly #canvas: HTMLCanvasElement;
  readonly #field: Field;
  readonly #sound: Sound;
  readonly #over = new AbortController();
  readonly #answers = new Map<number, (body: Extract<FromSession, { type: "answer" }>["body"]) => void>();
  #ask = 0;
  /** Orders that wait for each other. */
  #steps = Promise.resolve();
  #end: (end: End) => void = () => {};
  #picture: Size | undefined;
  #isShown = false;
  #hasName = false;
  #tellFirst: () => void = () => {};
  /** Something of OpenGL that the app wanted and did not get. */
  #lack: string | undefined;
  /** The last lines of the error output. A panic writes its text there. */
  #errors = "";
  /** Seconds since the last word of the program. */
  #quiet = 0;
  /** What the app said last about an exception that nobody caught. */
  #trace = "";

  constructor(
    options: Options,
    parts: Parts,
    module: WebAssembly.Module,
    files: readonly MachineFile[],
    crew: Crew,
    sound: Sound,
    step: () => void,
    hear?: Hear,
  ) {
    const { canvas, under, dark } = options;
    this.#canvas = canvas;
    this.#sound = sound;
    this.ended = new Promise((resolve) => {
      this.#end = resolve;
    });
    this.first = new Promise((resolve) => {
      this.#tellFirst = resolve;
    });
    this.#machine = new Machine(
      {
        program: { module, limits: parts.program.memory },
        digest: parts.program.digest,
        files,
        args: ["bareapk", "session"],
        workers: WORKERS,
        // Safari ends the whole page when one thread is late to ask for the fast version of a function that others have just
        // replaced (WebKit bug 336143). With work that is not shared, threads seldom run the same function at the same time.
        ...(isWebKit() ? { processors: 1 } : {}),
        hasGl: true,
      },
      {
        hand: (hear) => crew.hand(hear, (text) => this.fail(broken(text))),
        tell: (text, payload) => {
          hear?.(text, payload);
          this.#quiet = 0;
          this.#hear(JSON.parse(text) as FromSession, step);
        },
        gl: (message) => {
          if (message.type === "missing") this.#failGl(message);
          else if (message.type === "lacks") this.#lack ??= message.what;
          else this.#gl.hear(message);
        },
        sound: (at) => this.#sound.play(this.#machine.kit.memory, at),
        output: (stream, bytes) => {
          if (stream === 2) this.#errors = (this.#errors + new TextDecoder().decode(bytes)).slice(-4000);
        },
      },
    );
    const memory = this.#machine.kit.memory;
    this.#gl = openGl(under, memory, { fail: (why) => this.#failGl(why), seen: () => this.#checkFirst() });
    // An app can turn the device, and then its picture has another shape than the canvas.
    canvas.style.objectFit = "contain";
    this.#screen = Screen.of(canvas);
    this.#screen.look(true);
    this.#screen.watch(this.#machine.kit, (message) => {
      if (message.type === "failed") {
        this.#finish(broken(message.text));
        return;
      }
      this.#picture = message;
      this.#gl.shape(message.width, message.height);
      options.onSize?.({ width: message.width, height: message.height });
      this.#checkFirst();
    });
    void this.#machine.ended.then((end) => this.#machineEnded(end));
    this.#machine.send({
      type: "start",
      options: {
        image: "/image",
        apks: ["/app.apk"],
        profile: "/data",
        display: { ...displayOf(canvas), refresh_rate: 60 },
        theme: dark ? "dark" : "light",
        locale: navigator.language,
        time_zone: Intl.DateTimeFormat().resolvedOptions().timeZone,
        network: { mode: "off" },
        sound: true,
        asked_at: Math.round((performance.timeOrigin + performance.now()) * 1000),
      },
      frames: null,
    });
    const size = () => this.#picture ?? displayOf(canvas);
    this.#field = listen(canvas, size, (request) => void this.ask(request), this.#over.signal);
    this.#over.signal.addEventListener("abort", () => canvas.style.removeProperty("cursor"));
    this.#followSize();
  }

  #failGl(why: Failed): void {
    if (why.type === "missing") this.#finish(new EngineError("needs", "WebGL 2"));
    else if (why.type === "unseen") this.#finish(new EngineError("picture", "OpenGL"));
    else this.#finish(broken(why.text));
  }

  /** Loads files that the app will need, while the visitor looks at its first picture. */
  prepare(names: readonly string[]): void {
    void this.#machine.prepare(names);
  }

  /** Gives the program a message as it is. Nobody here waits for its answer. */
  send(message: unknown): void {
    this.#machine.send(message);
  }

  ask(body: Record<string, unknown>): Promise<Extract<FromSession, { type: "answer" }>["body"]> {
    const id = ++this.#ask;
    return new Promise((resolve) => {
      this.#answers.set(id, resolve);
      this.#machine.send({ type: "ask", id, body });
    });
  }

  back(): void {
    void this.ask({ request: "key", action: "press", code: 4, meta: 0 });
  }

  pause(paused: boolean): void {
    this.#sound.pause(paused);
    this.#steps = this.#steps.then(async () => {
      if (paused) {
        // The app hears that nobody sees it before its threads stop.
        await this.ask({ request: "visible", visible: false });
        await this.ask({ request: "pause" });
        this.#screen.look(false);
      } else {
        this.#screen.look(true);
        await this.ask({ request: "resume" });
        await this.ask({ request: "visible", visible: true });
        // Pictures that nobody saw are lost.
        await this.ask({ request: "redraw" });
      }
    });
  }

  /** Ends a start that stands still, so that no fault leaves the visitor without an answer. */
  expect(): void {
    const timer = setInterval(() => {
      // The browser slows a page down that nobody sees.
      const isExcused = document.hidden || this.#machine.isLoading;
      this.#quiet = isExcused ? 0 : this.#quiet + 1;
      if (this.#quiet >= SILENCE) this.#finish(new EngineError("crash", `no answer for ${SILENCE} seconds`));
    }, 1000);
    const stop = () => clearInterval(timer);
    void this.first.then(stop);
    this.#over.signal.addEventListener("abort", stop);
  }

  /** Something outside of the program has gone wrong. */
  fail(error: unknown): void {
    this.#finish(error instanceof EngineError ? error : new EngineError("crash", String(error)));
  }

  async stop(): Promise<void> {
    this.#finish("page");
  }

  /** Ends everything once. The memory goes with the last worker. */
  #finish(why: EngineError | "page" | "app"): void {
    if (this.#over.signal.aborted) return;
    this.#over.abort();
    this.#screen.leave();
    this.#machine.stop();
    this.#gl.stop();
    this.#sound.stop();
    this.#answers.clear();
    if (!(why instanceof EngineError)) this.#end({ by: why });
    else if (why.kind === "crash" && this.#lack)
      this.#end({ by: "error", error: new EngineError("needs", this.#lack) });
    else this.#end({ by: "error", error: why });
  }

  #checkFirst(): void {
    if (this.#picture && this.#isShown && this.#hasName && this.#gl.isComplete()) this.#tellFirst();
  }

  #hear(message: FromSession, step: () => void): void {
    switch (message.type) {
      case "ready":
        step();
        void this.ask({ request: "info" }).then((body) => {
          if ("Ok" in body) {
            const { label, package: name, version_name } = body.Ok;
            this.app = { label: String(label), package: String(name), version: String(version_name) };
          }
          this.#hasName = true;
          this.#checkFirst();
        });
        return;
      case "refused":
        this.#finish(errorOf(message.failure));
        return;
      case "answer":
        this.#answers.get(message.id)?.(message.body);
        this.#answers.delete(message.id);
        return;
      case "happened":
        this.#happened(message.event, step);
        return;
    }
  }

  #happened(event: { event: string } & Record<string, unknown>, step: () => void): void {
    switch (event.event) {
      case "started":
        step();
        return;
      case "first_frame":
        this.#isShown = true;
        this.#checkFirst();
        return;
      case "editor":
        this.#field.edit((event.area as Area | null) ?? undefined, this.#picture ?? displayOf(this.#canvas));
        return;
      case "pointer":
        this.#canvas.style.cursor = cursors[String(event.shape)] ?? "default";
        return;
      case "log":
        if (event.tag === "AndroidRuntime") this.#trace = String(event.message);
        return;
      case "ended": {
        // An app that ends itself after an exception has a code that is not 0.
        const isGood = event.reason !== "crashed" && !event.code;
        this.#finish(isGood ? "app" : crashOf(String(event.trace ?? this.#trace)));
        return;
      }
    }
  }

  #machineEnded(end: MachineEnd): void {
    if (end.type === "stopped") return;
    if (end.type === "exit" && end.code === 0) {
      this.#finish("app");
      return;
    }
    // Those before the last one were caught.
    const panic = [...this.#errors.matchAll(/panicked at [^\n]*\n([^\n]+)/g)].at(-1)?.[1];
    const text = end.type === "crash" ? end.text : "";
    if (text) console.warn(text);
    const [lack] = /memory allocation of \d+ bytes failed/.exec(this.#errors) ?? [];
    const reason = lack ?? panic ?? (text.split("\n")[0] || "the engine stopped");
    this.#finish(stopped(reason));
  }

  #followSize(): void {
    let last = displayOf(this.#canvas);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const observer = new ResizeObserver(() => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        const now = displayOf(this.#canvas);
        const isKnown = ({ width, height }: Size) => width === now.width && height === now.height;
        if (isKnown(last)) return;
        last = now;
        // The page has followed an app that turned the device.
        if (this.#picture && isKnown(this.#picture)) return;
        void this.ask({ request: "resize", ...now });
      }, SIZE_REST);
    });
    observer.observe(this.#canvas);
    this.#over.signal.addEventListener("abort", () => {
      clearTimeout(timer);
      observer.disconnect();
    });
  }
}

/** A small program with one instruction for 128 bits. */
const SIMD = new Uint8Array([
  0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 123, 3, 2, 1, 0, 10, 10, 1, 8, 0, 65, 0, 253, 15, 253, 98, 11,
]);

function missing(): Missing[] {
  if (typeof WebAssembly !== "object") return ["webassembly"];
  const out: Missing[] = [];
  if (!crossOriginIsolated) out.push("isolation");
  if (typeof SharedArrayBuffer !== "function" || typeof Atomics !== "object") out.push("threads");
  if (!WebAssembly.validate(SIMD)) out.push("simd");
  if (!("transferControlToOffscreen" in HTMLCanvasElement.prototype)) out.push("canvas");
  return out;
}

/** The last start on each canvas. A new one ends it, because a canvas shows one app. */
const turns = new WeakMap<HTMLCanvasElement, AbortController>();

/** Gets each message of the program as it comes, with the bytes that belong to it. */
export type Hear = (text: string, payload: Uint8Array) => void;

/**
 * `parts` is the list that the build of the demo writes, and `folder` is where its files are. `hear` is for tests that want more
 * than the page.
 */
export function engineFor(parts: Parts, folder: URL, hear?: Hear): Engine {
  return {
    missing,
    size: atOnce(parts).reduce((sum, part) => sum + part.wire, 0),
    async start(options) {
      const { apk, canvas } = options;
      options.signal.throwIfAborted();
      const turn = new AbortController();
      let isTold = false;
      // Files can still arrive when the page has shown why nothing starts.
      const onProgress: typeof options.onProgress = (progress) => isTold || options.onProgress(progress);
      const signal = AbortSignal.any([options.signal, turn.signal]);
      turns.get(canvas)?.abort(new DOMException("another app starts in its place", "AbortError"));
      turns.set(canvas, turn);
      // This is still in the click of the visitor.
      const sound = new Sound();
      let steps = 0;
      let isHere = false;
      // The program starts before the last file is here, but a person sees one thing after the other.
      const tellSteps = () => onProgress({ step: "start", loaded: Math.min(steps, STEPS), total: STEPS });
      const step = () => {
        steps++;
        if (isHere) tellSteps();
      };
      if (apk instanceof File) {
        await checkApk(apk).catch((error) => {
          sound.stop();
          throw error;
        });
        signal.throwIfAborted();
      }
      const crew = new Crew(WORKERS);
      let running: Running;
      try {
        const coming = await download(parts, folder, apk, signal, (done, total) => {
          if (steps < STEPS) onProgress({ step: "download", loaded: done, total });
        });
        const module = await coming.module;
        signal.throwIfAborted();
        running = new Running(options, parts, module, coming.files, crew, sound, step, hear);
        coming.all.then(
          () => {
            isHere = true;
            running.expect();
            if (steps > 0 && steps < STEPS) tellSteps();
          },
          (error) => running.fail(error),
        );
      } catch (error) {
        isTold = true;
        crew.end();
        sound.stop();
        if (error instanceof RangeError) throw new EngineError("memory", error.message);
        throw error;
      }
      const stop = () => void running.stop();
      turn.signal.addEventListener("abort", stop, { once: true });
      signal.addEventListener("abort", stop, { once: true });
      const end = await Promise.race([running.first, running.ended]);
      signal.removeEventListener("abort", stop);
      isTold = signal.aborted || end !== undefined;
      signal.throwIfAborted();
      if (end)
        throw end.by === "error" ? end.error : new EngineError("crash", "the app ended before its first picture");
      steps = STEPS;
      tellSteps();
      running.prepare(parts.files.filter((part) => part.soon).map((part) => part.name));
      return running;
    },
  };
}
