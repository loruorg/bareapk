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

export interface Loaded {
  readonly module: WebAssembly.Module;
  readonly files: readonly MachineFile[];
  readonly apk: { size: number; data: SharedArrayBuffer };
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

function join(pieces: readonly Uint8Array[], size: number): SharedArrayBuffer {
  const data = new SharedArrayBuffer(size);
  let at = 0;
  for (const piece of pieces) {
    new Uint8Array(data).set(piece, at);
    at += piece.length;
  }
  return data;
}

/** What a first visit loads. */
export function atOnce({ program, files }: Parts): Part[] {
  return [program, ...files.filter((part) => !part.later)];
}

export async function download(
  parts: Parts,
  folder: URL,
  apk: URL | File,
  signal: AbortSignal,
  tell: (loaded: number, total: number) => void,
): Promise<Loaded> {
  const failed = new AbortController();
  try {
    return await all(parts, folder, apk, AbortSignal.any([signal, failed.signal]), tell);
  } catch (error) {
    // One file is missing, so nobody needs the others.
    failed.abort();
    throw signal.aborted ? signal.reason : error;
  }
}

async function all(
  parts: Parts,
  folder: URL,
  apk: URL | File,
  signal: AbortSignal,
  tell: (loaded: number, total: number) => void,
): Promise<Loaded> {
  // The size of an APK that is not in the list is known when its answer begins, so nothing is told before that.
  let answer = apk instanceof File ? undefined : await patiently(() => ask(apk, signal), signal);
  const isPacked = answer?.headers.has("Content-Encoding") ?? false;
  const apkSize = isPacked ? 0 : Number(answer?.headers.get("Content-Length") ?? 0);
  const total = atOnce(parts).reduce((sum, part) => sum + part.wire, apkSize);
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

  const file = async (part: Part): Promise<MachineFile> => {
    const { name, size } = part;
    const url = new URL(part.url, folder);
    if (part.later) {
      return { name, size, load: (into) => patiently(async () => read(await ask(url), into, () => {})) };
    }
    const data = new SharedArrayBuffer(size);
    const count = counted(part.wire, size);
    await patiently(async () => read(await ask(url, signal), new Uint8Array(data), count()), signal);
    return { name, size, data };
  };
  const program = async () => {
    const { url, wire, size } = parts.program;
    const count = counted(wire, size);
    return patiently(async () => {
      const first = await ask(new URL(url, folder), signal);
      // The browser keeps the compiled code only for an answer that it has read itself. The copy is for the count.
      const copy = read(first.clone(), undefined, count());
      const compiled = WebAssembly.compileStreaming(first);
      // The copy knows better what has happened to the connection.
      compiled.catch(() => {});
      await copy;
      return compiled;
    }, signal);
  };
  const app = async () => {
    if (apk instanceof File) {
      const bytes = new Uint8Array(await apk.arrayBuffer());
      return { size: bytes.length, data: join([bytes], bytes.length) };
    }
    const count = counted(apkSize, apkSize || 1);
    const pieces = await patiently(async () => {
      const [own, all]: [Response, Uint8Array[]] = [answer ?? (await ask(apk, signal)), []];
      answer = undefined;
      await read(own, (piece) => all.push(piece), count());
      return all;
    }, signal);
    const size = pieces.reduce((sum, piece) => sum + piece.length, 0);
    return { size, data: join(pieces, size) };
  };
  const [module, files, own] = await Promise.all([program(), Promise.all(parts.files.map(file)), app()]);
  tell(total, total);
  return { module, files, apk: own };
}
