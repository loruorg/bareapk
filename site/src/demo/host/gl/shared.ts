/** What the threads of the program, the page and the workers with WebGL tell each other. */

/** Words at the start of a block of calls. The Rust side has the same list in `remote/stream.rs`. */
export const head = { done: 0, words: 1, result: 2, next: 4, calls: 5 } as const;

/** What `done` of a block says. A context that the browser has taken away draws nothing of it. */
export const done = { open: 0, drawn: 1, lost: 2 } as const;

/** In the place of the next block when nobody waits for one any more. No block has this address. */
export const CLOSED = 1;

/** Where the page shows the picture of a context, in parts of the whole screen from 0 to 1. */
export interface Place {
  readonly left: number;
  readonly top: number;
  readonly width: number;
  readonly height: number;
}

/** From a thread of the program to the page. */
export type GlMessage =
  /** A thread uses a context for the first time. Its blocks come through the port. */
  | { type: "open"; context: number; port: MessagePort }
  | { type: "place"; context: number; place: Place | undefined }
  /** The program knows that the context is lost, and sends it nothing more. */
  | { type: "left"; context: number }
  /** The app wants OpenGL, and this browser cannot draw it. */
  | { type: "missing" }
  /** The app asked for something that no page has, and got an error. */
  | { type: "lacks"; what: string };

/** From the page to the worker of a context. */
export type ToPainter =
  | { type: "start"; memory: WebAssembly.Memory; asBytes: boolean }
  | { type: "port"; port: MessagePort }
  /** One picture is in the page now. The memory of an older one comes back. */
  | { type: "seen"; spare?: ArrayBuffer }
  /** The pictures arrive empty, so they have to come as bytes. */
  | { type: "bytes" };

/** Why nothing more comes from a context. */
export type Failed =
  /** The browser has no WebGL 2 for a worker. */
  | { type: "missing" }
  /** The app has shown a surface, and no picture of it came. */
  | { type: "unseen" }
  | { type: "failed"; text: string };

/** A picture with four bytes for each pixel and its lowest row first. */
export interface Bytes {
  readonly pixels: ArrayBuffer;
  readonly width: number;
  readonly height: number;
}

/** From the worker of a context to the page. */
export type FromPainter =
  /** Safari can lose it on the way. */
  | { type: "picture"; picture: ImageBitmap | null }
  | ({ type: "bytes" } & Bytes)
  | { type: "ended" }
  /** The browser has taken the context away. */
  | { type: "lost" }
  | Failed;
