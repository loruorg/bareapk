/** Loads the files of the demo, and counts the bytes as they come over the network. */

import { EngineError } from "../engine.ts";

export interface Part {
  /** The path that the program sees. */
  readonly name: string;
  /** Below the folder of the demo, with a hash in it. */
  readonly url: string;
  readonly size: number;
  /** Bytes over the network, after the compression. */
  readonly wire: number;
}

export interface Parts {
  readonly program: Part & { readonly memory: { readonly initial: number; readonly maximum: number } };
  readonly files: readonly Part[];
}

export interface Loaded {
  readonly module: WebAssembly.Module;
  readonly files: { name: string; size: number; data: SharedArrayBuffer }[];
  readonly apk: { size: number; data: SharedArrayBuffer };
}

async function ask(url: URL, signal: AbortSignal): Promise<Response> {
  let answer: Response;
  try {
    answer = await fetch(url, { signal });
  } catch (error) {
    if (signal.aborted) throw signal.reason;
    throw new EngineError(
      "network",
      `${url.pathname} did not arrive (${error instanceof Error ? error.message : error})`,
    );
  }
  if (!answer.ok || !answer.body)
    throw new EngineError("network", `the server says ${answer.status} for ${url.pathname}`);
  return answer;
}

/** Reads an answer into shared memory. `count` hears how many bytes have come. */
async function read(answer: Response, into: Uint8Array | undefined, count: (bytes: number) => void): Promise<number> {
  let at = 0;
  const reader = answer.body?.getReader();
  try {
    for (let next = await reader?.read(); next && !next.done; next = await reader?.read()) {
      if (into && at + next.value.length > into.length)
        throw new EngineError("network", "a file is longer than its size");
      into?.set(next.value, at);
      at += next.value.length;
      count(next.value.length);
    }
  } catch (error) {
    if (error instanceof EngineError) throw error;
    throw new EngineError("network", `the connection broke (${error instanceof Error ? error.message : error})`);
  }
  if (into && at !== into.length) throw new EngineError("network", `a file has ${at} bytes and not ${into.length}`);
  return at;
}

async function whole(
  answer: Response,
  count: (bytes: number) => void,
): Promise<{ size: number; data: SharedArrayBuffer }> {
  const pieces: Uint8Array[] = [];
  const reader = answer.body?.getReader();
  let size = 0;
  for (let next = await reader?.read(); next && !next.done; next = await reader?.read()) {
    pieces.push(next.value);
    size += next.value.length;
    count(next.value.length);
  }
  return { size, data: join(pieces, size) };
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

export async function download(
  parts: Parts,
  folder: URL,
  apk: URL | File,
  signal: AbortSignal,
  tell: (loaded: number, total: number) => void,
): Promise<Loaded> {
  // The size of the APK is known when its answer begins, so nothing is told before that.
  const answer = apk instanceof File ? undefined : await ask(apk, signal);
  const packed = answer?.headers.get("Content-Encoding");
  const apkSize = packed ? 0 : Number(answer?.headers.get("Content-Length") ?? 0);
  const total = [parts.program, ...parts.files].reduce((sum, part) => sum + part.wire, apkSize);
  let loaded = 0;
  tell(0, total);
  const counted = (wire: number, size: number) => (bytes: number) => {
    loaded += (bytes * wire) / size;
    tell(Math.min(Math.round(loaded), total), total);
  };

  const file = async (part: Part) => {
    const data = new SharedArrayBuffer(part.size);
    await read(await ask(new URL(part.url, folder), signal), new Uint8Array(data), counted(part.wire, part.size));
    return { name: part.name, size: part.size, data };
  };
  const program = async () => {
    const { url, wire, size } = parts.program;
    const first = await ask(new URL(url, folder), signal);
    // The browser keeps the compiled code only for an answer that it has read itself. The copy is for the count.
    const copy = read(first.clone(), undefined, counted(wire, size));
    const [module] = await Promise.all([WebAssembly.compileStreaming(first), copy]);
    return module;
  };
  const app = async () => {
    if (answer) return whole(answer, counted(apkSize, apkSize || 1));
    const bytes = new Uint8Array(await (apk as File).arrayBuffer());
    return { size: bytes.length, data: join([bytes], bytes.length) };
  };
  const [module, files, own] = await Promise.all([program(), Promise.all(parts.files.map(file)), app()]);
  tell(total, total);
  return { module, files, apk: own };
}
