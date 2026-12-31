/**
 * The calls of WASI preview 1. The program keeps its files itself, in its own memory, so that all threads see the same ones.
 * This answers for the clock, random numbers, the output and the end, and gives the rest back to the program.
 */

import type { Views } from "./memory.ts";
import { type Kit, type Post, word } from "./shared.ts";

const ok = 0;
const badFile = 8;
const invalid = 28;
const missing = 52;
const illegalSeek = 70;

const realtime = 0;
const characterDevice = 2;
/** Read, write and the other rights of an open file. */
const allRights = 0x1fffffff;

export type Call = (...values: never[]) => unknown;

/** Ends the thread that throws it, without a report. */
export class Ended extends Error {}

function write64(views: Views, at: number, value: bigint): void {
  views.set32(at, Number(value & 0xffffffffn));
  views.set32((at >>> 0) + 4, Number(value >> 32n));
}

function list(texts: readonly string[], views: Views) {
  const encoded = texts.map((text) => new TextEncoder().encode(`${text}\0`));
  return {
    sizes(count: number, size: number): number {
      views.set32(count, encoded.length);
      views.set32(
        size,
        encoded.reduce((sum, text) => sum + text.length, 0),
      );
      return ok;
    },
    get(places: number, text: number): number {
      let at = text >>> 0;
      encoded.forEach((bytes, i) => {
        views.set32((places >>> 0) + 4 * i, at);
        views.bytes(at, bytes.length).set(bytes);
        at += bytes.length;
      });
      return ok;
    },
  };
}

export function wasi(kit: Kit, views: Views, post: Post, own: () => WebAssembly.Exports): Record<string, Call> {
  const words = new Int32Array(kit.words);
  const args = list(kit.args, views);
  const environment = list(kit.environment, views);
  /** Each worker has a clock with a start of its own. */
  const ahead = performance.timeOrigin - kit.start;

  const now = (clock: number): bigint => {
    if (clock !== realtime) return BigInt(Math.round((ahead + performance.now()) * 1e6));
    const time = performance.timeOrigin + performance.now();
    const whole = Math.floor(time);
    return BigInt(whole) * 1_000_000n + BigInt(Math.floor((time - whole) * 1e6));
  };

  const output = (stream: 1 | 2, parts: number, count: number, written: number): number => {
    const pieces: Uint8Array[] = [];
    let size = 0;
    for (let i = 0; i < count; i++) {
      const part = (parts >>> 0) + 8 * i;
      const piece = views.bytes(views.u32(part), views.u32(part + 4));
      pieces.push(piece);
      size += piece.length;
    }
    const bytes = new Uint8Array(size);
    let at = 0;
    for (const piece of pieces) {
      bytes.set(piece, at);
      at += piece.length;
    }
    if (size > 0) post({ type: "output", turn: Atomics.add(words, word.turn, 1), stream, bytes });
    views.set32(written, size);
    return ok;
  };

  /** The three streams that every program has. The input is empty. */
  const streams: Record<string, Call> = {
    fd_read: (_file: number, _parts: number, _count: number, read: number) => {
      views.set32(read, 0);
      return ok;
    },
    fd_write: (file: number, parts: number, count: number, written: number) =>
      file === 1 || file === 2 ? output(file, parts, count, written) : badFile,
    fd_fdstat_get: (_file: number, stat: number) => {
      views.bytes(stat, 24).fill(0);
      views.set8(stat, characterDevice);
      views.set32((stat >>> 0) + 8, allRights);
      return ok;
    },
    fd_filestat_get: (_file: number, stat: number) => {
      views.bytes(stat, 64).fill(0);
      views.set8((stat >>> 0) + 16, characterDevice);
      return ok;
    },
    fd_seek: () => illegalSeek,
    fd_tell: () => illegalSeek,
    fd_prestat_get: () => badFile,
    fd_fdstat_set_flags: () => ok,
    fd_sync: () => ok,
    fd_datasync: () => ok,
    fd_close: () => ok,
  };

  const calls: Record<string, Call> = {
    args_sizes_get: args.sizes,
    args_get: args.get,
    environ_sizes_get: environment.sizes,
    environ_get: environment.get,
    clock_res_get: (_clock: number, at: number) => {
      views.set64(at, 1000);
      return ok;
    },
    clock_time_get: (clock: number, _precision: bigint, at: number) => {
      write64(views, at, now(clock));
      return ok;
    },
    random_get: (at: number, count: number) => {
      const bytes = views.bytes(at, count);
      // The browser gives at most this much at once, and none into shared memory.
      for (let done = 0; done < bytes.length; done += 65536) {
        bytes.set(crypto.getRandomValues(new Uint8Array(Math.min(65536, bytes.length - done))), done);
      }
      return ok;
    },
    sched_yield: () => {
      Atomics.wait(words, word.still, 0, 0);
      return ok;
    },
    poll_oneoff: (questions: number, answers: number, count: number, told: number) => {
      if (count === 0) return invalid;
      const clocks: { question: number; left: number }[] = [];
      for (let i = 0; i < count; i++) {
        const question = (questions >>> 0) + 48 * i;
        // Only clocks are asked here. The files of the program have waits of their own.
        if (views.u8(question + 8) !== 0) return missing;
        const time = views.u64(question + 24) / 1e6;
        const isDate = (views.u8(question + 40) & 1) === 1;
        const clock = views.u32(question + 16);
        clocks.push({ question, left: isDate ? time - Number(now(clock)) / 1e6 : time });
      }
      const first = Math.min(...clocks.map((clock) => clock.left));
      if (first > 0) Atomics.wait(words, word.still, 0, first);
      let answer = answers >>> 0;
      const due = clocks.filter((clock) => clock.left <= first);
      for (const { question } of due) {
        views.bytes(answer, 32).fill(0);
        views.bytes(answer, 8).set(views.bytes(question, 8));
        answer += 32;
      }
      views.set32(told, due.length);
      return ok;
    },
    proc_exit: (code: number) => {
      post({ type: "exit", turn: Atomics.add(words, word.turn, 1), code });
      throw new Ended();
    },
  };

  const reported = new Set<string>();
  const unknown = (name: string): number => {
    if (!reported.has(name)) {
      reported.add(name);
      const bytes = new TextEncoder().encode(`the host has no ${name}\n`);
      post({ type: "output", turn: Atomics.add(words, word.turn, 1), stream: 2, bytes });
    }
    return missing;
  };

  const filed = (name: string): Call => {
    const stream = streams[name] as ((...values: unknown[]) => unknown) | undefined;
    return (...values: unknown[]) => {
      const isStream = name.startsWith("fd_") && (values[0] as number) >= 0 && (values[0] as number) <= 2;
      if (isStream) return stream ? stream(...values) : badFile;
      const call = own()[`fs_${name}`] as ((...values: unknown[]) => unknown) | undefined;
      if (call) return call(...values);
      // Libc asks for folders until one is missing.
      return name === "fd_prestat_get" ? badFile : unknown(name);
    };
  };

  for (const { module, name, kind } of WebAssembly.Module.imports(kit.module)) {
    if (module !== "wasi_snapshot_preview1" || kind !== "function" || calls[name]) continue;
    calls[name] = name.startsWith("fd_") || name.startsWith("path_") ? filed(name) : () => unknown(name);
  }
  return calls;
}
