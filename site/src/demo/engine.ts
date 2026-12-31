/** What the page needs from the engine for the browser. The module is loaded only after the visitor asks for it. */

/** Things a browser can lack. The page has one sentence for each. */
export type Missing = "webassembly" | "threads" | "isolation" | "simd" | "memory" | "canvas" | "webgl";

export type ErrorKind =
  /** A file did not arrive. The same call can work a moment later. */
  | "network"
  /** The browser gave less memory than the engine needs. */
  | "memory"
  /** The file cannot be run. `detail` is a clause that says why, such as "it is not an APK". */
  | "apk"
  /** The app needs something that this browser or the engine for it does not have. `detail` names it, such as "WebGL 2". */
  | "needs"
  /** The app ran, but this browser showed nothing of what it draws with `detail`. */
  | "picture"
  /** The app or the engine stopped with an error. */
  | "crash";

export class EngineError extends Error {
  constructor(
    readonly kind: ErrorKind,
    /** One plain phrase for the visitor, such as "machine code for arm64". Never a stack trace. */
    readonly detail: string,
  ) {
    super(`${kind}: ${detail}`);
  }
}

export interface Progress {
  /** `start` begins when every byte is there, and ends with the first picture. */
  step: "download" | "start";
  /** Bytes as they come over the network, for all files together. A file from the cache counts as loaded at once. */
  loaded: number;
  /** Known before the first byte, from the list of files. It never changes during a start. */
  total: number;
}

export interface Options {
  /** The page owns its size in CSS. The engine sets `width` and `height` and follows changes of the size. */
  canvas: HTMLCanvasElement;
  /**
   * An empty element below `canvas`, with the same place and size. The engine puts the canvases for OpenGL into it and
   * takes them out at the end.
   */
  under: HTMLElement;
  apk: URL | File;
  dark: boolean;
  onProgress(progress: Progress): void;
  /**
   * Comes with the first picture and with each other size, in pixels of the app. An app that turns the device gets a wide
   * picture. The canvas keeps the shape of the picture and leaves the rest empty, or the page gives it the new shape.
   */
  onSize?(size: { width: number; height: number }): void;
  /** Ends a download or a start. The promise then rejects with the reason of the signal. */
  signal: AbortSignal;
}

export interface App {
  label: string;
  package: string;
  version: string;
}

export type End = { by: "page" } | { by: "app" } | { by: "error"; error: EngineError };

export interface Session {
  readonly app: App;
  /** Resolves once, when the app has ended for any reason. It never rejects. */
  readonly ended: Promise<End>;
  /** The back key of a phone. */
  back(): void;
  /** The page is hidden or scrolled away: no pictures, no sound, no processor time. */
  pause(paused: boolean): void;
  /** Ends every worker and frees the memory. The canvas keeps its last picture. */
  stop(): Promise<void>;
}

export interface Engine {
  /** Answers at once and loads nothing. Empty when the demo can run. */
  missing(): Missing[];
  /** Bytes of a first visit without the APK, from the list of files that is in the module. */
  readonly size: number;
  /** Resolves with the first picture on the canvas. Rejects with an `EngineError`. A second start after `stop` works. */
  start(options: Options): Promise<Session>;
}
