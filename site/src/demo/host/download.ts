/** Loads the files of the demo, and counts the bytes as they come over the network. */

import { EngineError } from "../engine.ts";
import type { MachineFile } from "./machine.ts";

export interface Part {
  /** The path that the program sees. */
  readonly name: string;
  /** Below the folder of the demo, with a hash in it. */
  readonly url: string;
  readonly size: number;
  /** Bytes over the network, after the compression. */
  readonly wire: number;
  /** Comes only when the program asks for it, and does not count for the first visit. */
  readonly later?: boolean;
  /** One of the later files that the app will need soon, so it comes by itself when the first picture is there. */
  readonly soon?: boolean;
}

/** An app as its makers have released it. */
export interface AppPart extends Part {
  /** The text of its license, beside it. */
  readonly license?: string;
}

export interface Parts {
  /** Whether everything in it comes from open sources, so that it may be published. */
  readonly isOpen: boolean;
  readonly program: Part & {
    readonly memory: { readonly initial: number; readonly maximum: number };
    /** Names exactly this program. A start image fits no other one. */
    readonly digest: string;
  };
  readonly files: readonly Part[];
  /** Apps that the page offers. */
  readonly apps: readonly AppPart[];
  /** Where the platform comes from, its licenses, and sources that must be there for everybody. The engine does not load them. */
  readonly papers: readonly Part[];
}

/** What is on its way. The program can start with it, because it waits for each file when it reads it. */
export interface Coming {
  readonly module: Promise<WebAssembly.Module>;
  readonly files: readonly MachineFile[];
  /** Everything has come, or one file does not come. */
  readonly all: Promise<void>;
}

async function ask(url: URL, signal?: AbortSignal): Promise<Response> {
  let answer: Response;
  try {
    answer = await fetch(url, { signal: signal ?? null });
  } catch (error) {
    if (signal?.aborted) throw signal.reason;
    throw new Broken("network", `${url.pathname} did not arrive (${error instanceof Error ? error.message : error})`);
  }
  if (!answer.ok || !answer.body) {
    const Kind = answer.status >= 500 || answer.status === 429 ? Broken : EngineError;
    throw new Kind("network", `the server says ${answer.status} for ${url.pathname}`);
  }
  return answer;
}

/** Can work a moment later. */
class Broken extends EngineError {}

/** Milliseconds before each new try. They are short, because somebody waits. */
const PAUSES = [300, 1000, 3000];

/** Tries again when the connection has broken. */
async function patiently<T>(work: () => Promise<T>, signal?: AbortSignal): Promise<T> {
  for (const pause of PAUSES) {
    try {
      return await work();
    } catch (error) {
      if (!(error instanceof Broken) || signal?.aborted) throw error;
      await new Promise((resolve) => setTimeout(resolve, pause));
    }
  }
  return work();
}

/** Reads an answer into shared memory, or gives its pieces. `count` hears how many bytes have come. */
async function read(
  answer: Response,
  into: Uint8Array | ((piece: Uint8Array) => void) | undefined,
  count: (bytes: number) => void,
): Promise<void> {
  const room = into instanceof Uint8Array ? into : undefined;
  let at = 0;
  const reader = answer.body?.getReader();
  try {
    for (let next = await reader?.read(); next && !next.done; next = await reader?.read()) {
      const piece = next.value;
      if (room && at + piece.length > room.length) throw new EngineError("network", "a file is longer than its size");
      room?.set(piece, at);
      if (typeof into === "function") into(piece);
      at += piece.length;
      count(piece.length);
    }
  } catch (error) {
    if (error instanceof EngineError) throw error;
    throw new Broken("network", `the connection broke (${error instanceof Error ? error.message : error})`);
  }
  if (room && at !== room.length) throw new EngineError("network", `a file has ${at} bytes and not ${room.length}`);
}

/** What a first visit loads. */
export function atOnce({ program, files }: Parts): Part[] {
  return [program, ...files.filter((part) => !part.later)];
}

/** Files that come at the same time, after the program. Most are small, and far from the server each one costs a way there and back. */
const LANES = 24;

/** A promise that nobody has to hear when it fails. */
function promise(): { done: Promise<void>; resolve: () => void; reject: (error: unknown) => void } {
  let resolve = () => {};
  let reject: (error: unknown) => void = () => {};
  const done = new Promise<void>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  done.catch(() => {});
  return { done, resolve, reject };
}

/** Takes a file of the visitor in parts. As a whole, a large one would need its memory twice, and a browser can refuse that. */
async function copy(file: File, into: Uint8Array): Promise<void> {
  const PART = 8 << 20;
  for (let at = 0; at < file.size; at += PART)
    into.set(new Uint8Array(await file.slice(at, at + PART).arrayBuffer()), at);
}

/** Begins to load everything: the program first, because it has work after its last byte, then the files in their order. */
export async function download(
  parts: Parts,
  folder: URL,
  apk: URL | File,
  outer: AbortSignal,
  tell: (loaded: number, total: number) => void,
): Promise<Coming> {
  const failed = new AbortController();
  const signal = AbortSignal.any([outer, failed.signal]);
  const known = apk instanceof File ? undefined : parts.apps.find((app) => new URL(app.url, folder).href === apk.href);
  // The size of an APK that is not in the list is known when its answer begins, so nothing is told before that.
  let answer = known || apk instanceof File ? undefined : await patiently(() => ask(apk, signal), signal);
  const isPacked = answer?.headers.has("Content-Encoding") ?? false;
  const apkWire = known?.wire ?? (isPacked ? 0 : Number(answer?.headers.get("Content-Length") ?? 0));
  const total = atOnce(parts).reduce((sum, part) => sum + part.wire, apkWire);
  let loaded = 0;
  tell(0, total);
  /** Gives a new count for each try of a file. Bytes that have come before do not count again. */
  const counted = (wire: number, size: number) => {
    let most = 0;
    return () => {
      let now = 0;
      return (bytes: number) => {
        now += bytes;
        if (now <= most) return;
        loaded += ((now - most) * wire) / size;
        most = now;
        tell(Math.min(Math.round(loaded), total), total);
      };
    };
  };

  const queue: (() => Promise<void>)[] = [];
  /** A file that comes in its turn. */
  const inTurn = (name: string, size: number, load: (into: Uint8Array) => Promise<void>): MachineFile => {
    const data = new SharedArrayBuffer(size);
    const { done, resolve, reject } = promise();
    queue.push(async () => {
      try {
        await load(new Uint8Array(data));
      } catch (error) {
        reject(error);
        throw error;
      }
      resolve();
    });
    return { name, size, data, ready: done };
  };

  const app = async (): Promise<MachineFile> => {
    const name = "/app.apk";
    if (apk instanceof File) {
      return inTurn(name, apk.size, (into) => copy(apk, into));
    }
    const own = async () => {
      const next = answer ?? (await ask(apk, signal));
      answer = undefined;
      return next;
    };
    if (apkWire > 0) {
      const count = counted(apkWire, apkWire);
      return inTurn(name, apkWire, (into) => patiently(async () => read(await own(), into, count()), signal));
    }
    // Its size is not known, so it must be here before it gets its place.
    const pieces = await patiently(async () => {
      const all: Uint8Array[] = [];
      await read(
        await own(),
        (piece) => all.push(piece),
        () => {},
      );
      return all;
    }, signal);
    const bytes = new Uint8Array(await new Blob(pieces as BlobPart[]).arrayBuffer());
    return inTurn(name, bytes.length, async (into) => into.set(bytes));
  };
  const file = (part: Part): MachineFile => {
    const { name, size } = part;
    const url = new URL(part.url, folder);
    if (part.later) {
      return { name, size, load: (into) => patiently(async () => read(await ask(url), into, () => {})) };
    }
    const count = counted(part.wire, size);
    return inTurn(name, size, (into) => patiently(async () => read(await ask(url, signal), into, count()), signal));
  };
  const files = [await app(), ...parts.files.map(file)];

  const program = promise();
  const { url, wire, size } = parts.program;
  const count = counted(wire, size);
  const module = patiently(async () => {
    const first = await ask(new URL(url, folder), signal);
    // The browser keeps the compiled code only for an answer that it has read itself. The copy is for the count.
    const copy = read(first.clone(), undefined, count());
    const compiled = WebAssembly.compileStreaming(first);
    // The copy knows better what has happened to the connection.
    compiled.catch(() => {});
    await copy;
    program.resolve();
    return compiled;
  }, signal);
  module.catch(program.reject);

  const lane = async () => {
    for (let next = queue.shift(); next; next = queue.shift()) await next();
  };
  const all = (async () => {
    try {
      await program.done;
      await Promise.all(Array.from({ length: LANES }, lane));
      tell(total, total);
    } catch (error) {
      // One file is missing, so nobody needs the others.
      failed.abort();
      throw outer.aborted ? outer.reason : error;
    }
  })();
  all.catch(() => {});
  return { module, files, all };
}
