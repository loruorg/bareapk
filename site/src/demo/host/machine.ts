/** A running program, seen from the page: it makes the workers, loads files, and gives out what the program says in its order. */

import type { GlMessage } from "./gl/shared.ts";
import { memoryFor, memoryLimits } from "./memory.ts";
import { RingWriter } from "./ring.ts";
import { absent, asked, type FromThread, type HostFile, here, type Kit, lost, word, wordsFor } from "./shared.ts";

/** Messages wait here until the program takes them. It must be a power of two. */
const RING = 1 << 20;
/** Bytes for the stack of a thread that names no size. Stacks lie in the one memory and count in full. */
const STACK = 256 * 1024;
/** A program with more threads than this has lost control of them. */
const MOST_WORKERS = 192;

export interface MachineFile {
  readonly name: string;
  readonly size: number;
  /** All bytes, when the file is here already or on its way. */
  readonly data?: SharedArrayBuffer;
  /** Comes when `data` is full. Until then the program waits when it reads the file. */
  readonly ready?: Promise<void>;
  /** Fills the file when the program asks for it. */
  load?(into: Uint8Array): Promise<void>;
}

/** A worker of the browser or of Node. */
export interface Hand {
  start(kit: Kit): void;
  end(): unknown;
}

export interface Surroundings {
  /** Makes a worker. `hear` gets its messages, and `fail` the reason when it could not start. */
  hand(hear: (message: FromThread) => void, fail: (reason: string) => void): Hand;
  tell(text: string, payload: Uint8Array): void;
  output(stream: 1 | 2, bytes: Uint8Array): void;
  /** The program plays the ring of sound at this place in its memory, or nothing. */
  sound?(at: number | undefined): void;
  write?(name: string, at: number, bytes: Uint8Array): void;
  /** Something for the OpenGL surfaces. */
  gl?(message: GlMessage): void;
}

export interface Program {
  readonly module: WebAssembly.Module;
  /** The same as bytes, for the limits of its memory. */
  readonly bytes: Uint8Array;
}

export interface MachineOptions {
  readonly program: Program | { module: WebAssembly.Module; limits: { initial: number; maximum: number } };
  readonly files: readonly MachineFile[];
  /** Names exactly this program, so that it takes only a start image of its own. */
  readonly digest: string;
  readonly args?: readonly string[];
  readonly environment?: readonly string[];
  /** Workers at the start. */
  readonly workers?: number;
  /** The surroundings have a `write`. */
  readonly takesFiles?: boolean;
  /** The surroundings have a `gl`. */
  readonly hasGl?: boolean;
  /** How many threads may share one piece of work. All of the computer when this is not there. */
  readonly processors?: number;
}

export type MachineEnd = { type: "exit"; code: number } | { type: "crash"; text: string } | { type: "stopped" };

export class Machine {
  readonly kit: Kit;
  readonly ended: Promise<MachineEnd>;
  readonly #surroundings: Surroundings;
  readonly #files: readonly MachineFile[];
  readonly #words: Int32Array;
  readonly #ring: RingWriter;
  readonly #hands: Hand[] = [];
  readonly #early = new Map<number, FromThread>();
  #turn = 0;
  #loads = 0;
  #end: ((end: MachineEnd) => void) | undefined;

  constructor(options: MachineOptions, surroundings: Surroundings) {
    const { program } = options;
    const limits = "limits" in program ? program.limits : memoryLimits(program.bytes);
    const words = wordsFor(options.files.length);
    const ring = new SharedArrayBuffer(RING);
    this.#surroundings = surroundings;
    this.#files = options.files;
    this.#words = new Int32Array(words);
    this.#ring = new RingWriter(words, ring);
    this.kit = {
      module: program.module,
      memory: memoryFor(limits),
      words,
      ring,
      files: options.files.map(
        ({ name, size, data }): HostFile => ({ name, size, data: data ?? new SharedArrayBuffer(size) }),
      ),
      args: options.args ?? ["bareapk"],
      environment: [`RUST_MIN_STACK=${STACK}`, `BAREAPK_PROGRAM=${options.digest}`, ...(options.environment ?? [])],
      start: performance.timeOrigin + performance.now(),
      takesFiles: options.takesFiles ?? false,
      hasGl: options.hasGl ?? false,
      processors: options.processors ?? navigator.hardwareConcurrency,
    };
    options.files.forEach((file, i) => {
      if (!file.data) return;
      Atomics.store(this.#words, word.files + i, file.ready ? asked : here);
      file.ready?.then(
        () => this.#set(i, here),
        () => this.#set(i, lost),
      );
    });
    this.ended = new Promise((resolve) => {
      this.#end = resolve;
    });
    for (let i = 0; i < (options.workers ?? 8); i++) this.#grow();
  }

  get workers(): number {
    return this.#hands.length;
  }

  send(message: unknown): void {
    if (this.#end) this.#ring.send(JSON.stringify(message));
  }

  /** Loads files before the program asks for them, one after the other, so that the ones it asks for go first. */
  async prepare(names: readonly string[]): Promise<void> {
    for (const name of names) {
      const index = this.#files.findIndex((file) => file.name === name);
      if (!this.#end) return;
      if (index < 0 || Atomics.compareExchange(this.#words, word.files + index, absent, asked) !== absent) continue;
      await this.#load(index, absent);
    }
  }

  stop(): void {
    this.#finish({ type: "stopped" });
  }

  #finish(end: MachineEnd): void {
    const tell = this.#end;
    if (!tell) return;
    this.#end = undefined;
    this.#ring.close();
    for (const hand of this.#hands) hand.end();
    tell(end);
  }

  #grow(): void {
    if (this.#hands.length >= MOST_WORKERS) {
      this.#finish({ type: "crash", text: `the program wants more than ${MOST_WORKERS} threads` });
      return;
    }
    const hand = this.#surroundings.hand(
      (message) => this.#hear(message),
      (reason) => this.#finish({ type: "crash", text: `a worker did not start: ${reason}` }),
    );
    this.#hands.push(hand);
    hand.start(this.kit);
  }

  #hear(message: FromThread): void {
    if (!this.#end) return;
    if (!("turn" in message)) {
      this.#act(message);
      return;
    }
    this.#early.set(message.turn, message);
    for (let next = this.#early.get(this.#turn); next; next = this.#early.get(this.#turn)) {
      this.#early.delete(this.#turn++);
      this.#act(next);
    }
  }

  #act(message: FromThread): void {
    switch (message.type) {
      case "tell":
        this.#surroundings.tell(message.text, message.payload);
        return;
      case "output":
        this.#surroundings.output(message.stream, message.bytes);
        return;
      case "write":
        this.#surroundings.write?.(message.name, message.at, message.bytes);
        return;
      case "sound":
        this.#surroundings.sound?.(message.at === 0 ? undefined : message.at);
        return;
      case "grow":
        // One message can stand for several threads, and some of them have found a worker by now.
        while (this.#end && this.#free() < 0) this.#grow();
        return;
      case "gl":
        this.#surroundings.gl?.(message.message);
        return;
      case "load":
        void this.#load(message.file);
        return;
      case "exit":
        this.#finish({ type: "exit", code: message.code });
        return;
      case "crash":
        this.#finish({ type: "crash", text: message.text });
        return;
    }
  }

  /** Workers that nobody needs, with those that are still on their way. Below zero, so many are missing. */
  #free(): number {
    const begins = this.#hands.length - Atomics.load(this.#words, word.begun);
    return Atomics.load(this.#words, word.free) + begins;
  }

  /** `failed` is the state of a file that did not come. */
  async #load(index: number, failed = lost): Promise<void> {
    const [file, place] = [this.#files[index], this.kit.files[index]];
    if (!file || !place) return;
    let state: number = here;
    this.#loads += 1;
    try {
      if (!file.load) throw new Error("nobody can load it");
      await file.load(new Uint8Array(place.data));
    } catch (error) {
      state = failed;
      const text = `${file.name} could not be loaded: ${error instanceof Error ? error.message : error}\n`;
      this.#surroundings.output(2, new TextEncoder().encode(text));
    }
    this.#loads -= 1;
    this.#set(index, state);
  }

  /** Whether the program waits for a file that is on its way. */
  get isLoading(): boolean {
    return this.#loads > 0;
  }

  /** Wakes the threads that wait for a file. */
  #set(index: number, state: number): void {
    Atomics.store(this.#words, word.files + index, state);
    Atomics.notify(this.#words, word.files + index);
  }
}
