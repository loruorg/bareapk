import { type ChildProcessByStdio, spawn } from "node:child_process";
import { createInterface } from "node:readline";
import type { Readable, Writable } from "node:stream";
import { ADVICE } from "./program.js";
import type { AppEvent, SetupEvent } from "./types.js";

/** A request that failed. `kind` is for programs: `not_found`, `timeout`, `ended` and others. */
export class BareApkError extends Error {
  override readonly name = "BareApkError";
  constructor(
    readonly kind: string,
    message: string,
  ) {
    super(message);
  }
}

interface Waiting {
  resolve(value: unknown): void;
  reject(error: Error): void;
  onEvent: ((event: SetupEvent) => void) | undefined;
}

type Message =
  | { app: string; event: Record<string, unknown> }
  | { request: number; event: Record<string, unknown> }
  | { id: number | null; result: unknown }
  | { id: number | null; error: { kind: string; message: string } };

const toCamel = (name: string) => name.replace(/_([a-z])/g, (_, letter: string) => letter.toUpperCase());
const toSnake = (name: string) => name.replace(/[A-Z]/g, (letter) => `_${letter.toLowerCase()}`);

/** Field names change between `snake_case` and `camelCase`. Names inside `extras` belong to the app and stay. */
function rename(value: unknown, change: (name: string) => string): unknown {
  if (Array.isArray(value)) return value.map((item) => rename(item, change));
  if (value === null || typeof value !== "object") return value;
  const entries = Object.entries(value).filter(([, field]) => field !== undefined);
  return Object.fromEntries(
    entries.map(([name, field]) => [change(name), name === "extras" ? field : rename(field, change)]),
  );
}

/** The `bareapk driver` process. It answers JSON lines, in any order. */
export class Driver {
  readonly #process: ChildProcessByStdio<Writable, Readable, null>;
  readonly #waiting = new Map<number, Waiting>();
  readonly #listeners = new Map<string, Set<(event: AppEvent | null) => void>>();
  readonly #past = new Map<string, AppEvent[]>();
  readonly #ended: Promise<void>;
  #last = 0;
  #failure: BareApkError | undefined;

  constructor(program: string, args: readonly string[]) {
    this.#process = spawn(program, args, { stdio: ["pipe", "pipe", "inherit"], windowsHide: true });
    this.#process.stdin.on("error", () => {});
    this.#ended = new Promise((resolve) => {
      this.#process.on("error", (error) => {
        const why = "code" in error && error.code === "ENOENT" ? `${program} is not there. ${ADVICE}` : error.message;
        this.#finish(new BareApkError("not_found", `cannot start bareapk: ${why}`));
        resolve();
      });
      this.#process.on("close", () => {
        this.#finish(new BareApkError("ended", "the bareapk program has ended"));
        resolve();
      });
    });
    createInterface({ input: this.#process.stdout }).on("line", (line) => this.#read(JSON.parse(line) as Message));
  }

  ask<T>(method: string, params: object, onEvent?: (event: SetupEvent) => void): Promise<T> {
    if (this.#failure) return Promise.reject(this.#failure);
    const id = ++this.#last;
    return new Promise<T>((resolve, reject) => {
      this.#waiting.set(id, { resolve: resolve as (value: unknown) => void, reject, onEvent });
      this.#process.stdin.write(`${JSON.stringify({ id, method, params: rename(params, toSnake) })}\n`);
    });
  }

  /** Events of an app since its start. The iteration ends with the app. */
  async *events(app: string): AsyncGenerator<AppEvent, void, undefined> {
    const queue: (AppEvent | null)[] = [...(this.#past.get(app) ?? [])];
    let wake = () => {};
    const listen = (event: AppEvent | null) => {
      queue.push(event);
      wake();
    };
    const listeners = this.#listeners.get(app) ?? new Set();
    this.#listeners.set(app, listeners.add(listen));
    if (this.#failure) queue.push(null);
    try {
      for (;;) {
        const event = queue.shift();
        if (event === undefined) {
          await new Promise<void>((resolve) => {
            wake = resolve;
          });
          continue;
        }
        if (event === null) return;
        yield event;
        if (event.event === "ended") return;
      }
    } finally {
      listeners.delete(listen);
    }
  }

  #read(message: Message): void {
    if ("request" in message) {
      this.#waiting.get(message.request)?.onEvent?.(rename(message.event, toCamel) as SetupEvent);
      return;
    }
    if ("event" in message) {
      const event = rename(message.event, toCamel) as AppEvent;
      // Lines of the log can be read later with `logs`, so only the other events are kept.
      if (event.event !== "log") this.#past.set(message.app, [...(this.#past.get(message.app) ?? []), event]);
      for (const listen of this.#listeners.get(message.app) ?? []) listen(event);
      return;
    }
    const waiting = message.id === null ? undefined : this.#waiting.get(message.id);
    if (!waiting || message.id === null) return;
    this.#waiting.delete(message.id);
    if ("error" in message) waiting.reject(new BareApkError(message.error.kind, message.error.message));
    else waiting.resolve(rename(message.result, toCamel));
  }

  #finish(failure: BareApkError): void {
    this.#failure ??= failure;
    for (const waiting of this.#waiting.values()) waiting.reject(this.#failure);
    this.#waiting.clear();
    for (const listeners of this.#listeners.values()) for (const listen of listeners) listen(null);
  }

  async close(): Promise<void> {
    this.#process.stdin.end();
    await this.#ended;
  }
}
