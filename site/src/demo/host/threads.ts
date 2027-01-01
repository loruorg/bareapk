/**
 * Threads of the program in workers. A worker that waits hears nothing, so a new thread goes into a queue in shared memory, and
 * the next free worker takes it from there. The page makes more workers when there are not enough.
 */

import { calls } from "./calls.ts";
import { glCalls } from "./gl/thread.ts";
import { Views } from "./memory.ts";
import { type Kit, lock, type Post, QUEUE, unlock, word } from "./shared.ts";
import { type Call, Ended, wasi } from "./wasi.ts";

/** Nobody has put the data of the program into the memory. */
const untouched = 0;
const filling = 1;
/** The first thread has started another one, so it has all the memory that the program takes at its start. */
const ready = 2;
/** WASI allows no more. */
const LAST_THREAD = 2 ** 29 - 1;

/** Puts a thread into the queue. False when too many wait there. */
function enqueue(words: Int32Array, thread: number, argument: number): boolean {
  lock(words, word.queueLock);
  const end = Atomics.load(words, word.queueEnd);
  const isFull = end - Atomics.load(words, word.queueStart) >= QUEUE;
  if (!isFull) {
    const place = word.queue + 2 * (end % QUEUE);
    Atomics.store(words, place, thread);
    Atomics.store(words, place + 1, argument);
    Atomics.store(words, word.queueEnd, end + 1);
  }
  unlock(words, word.queueLock);
  if (isFull) return false;
  Atomics.sub(words, word.free, 1);
  Atomics.add(words, word.waiting, 1);
  Atomics.notify(words, word.waiting, 1);
  return true;
}

function dequeue(words: Int32Array): { thread: number; argument: number } {
  for (;;) {
    const waiting = Atomics.load(words, word.waiting);
    if (waiting === 0) Atomics.wait(words, word.waiting, 0);
    else if (Atomics.compareExchange(words, word.waiting, waiting, waiting - 1) === waiting) break;
  }
  lock(words, word.queueLock);
  const start = Atomics.load(words, word.queueStart);
  const place = word.queue + 2 * (start % QUEUE);
  const next = { thread: Atomics.load(words, place), argument: Atomics.load(words, place + 1) };
  Atomics.store(words, word.queueStart, start + 1);
  unlock(words, word.queueLock);
  return next;
}

/**
 * The life of a worker. It returns only when a thread has ended the program.
 *
 * The first instance puts the data of the program into the memory. Only that one also has the values of the first thread that
 * other threads do not see, so it has to run that thread itself.
 *
 * The others are made when the memory has its size. In Safari an instance that is older than a part of the memory can read and
 * write there, but it can never fill or copy that part at once.
 */
export function serve(kit: Kit, post: Post): void {
  const words = new Int32Array(kit.words);
  const views = new Views(kit.memory);
  const turn = () => Atomics.add(words, word.turn, 1);
  const spawn = (argument: number): number => {
    if (Atomics.compareExchange(words, word.memory, filling, ready) === filling) Atomics.notify(words, word.memory);
    const thread = Atomics.add(words, word.lastThread, 1) + 1;
    if (thread > LAST_THREAD || !enqueue(words, thread, argument)) return -6;
    if (Atomics.load(words, word.free) < 0) post({ type: "grow" });
    return thread;
  };
  try {
    const isFirst = Atomics.compareExchange(words, word.memory, untouched, filling) === untouched;
    if (!isFirst) Atomics.wait(words, word.memory, filling);
    const instance: WebAssembly.Instance = new WebAssembly.Instance(kit.module, {
      env: { memory: kit.memory },
      wasi: { "thread-spawn": spawn },
      wasi_snapshot_preview1: wasi(kit, views, post, () => instance.exports) as WebAssembly.ModuleImports,
      bareapk: {
        ...calls(kit, views, post),
        ...glCalls(kit, views, post),
        attempt: attempts(() => instance.exports),
      } as WebAssembly.ModuleImports,
    });
    const { _start, wasi_thread_start, bareapk_screen } = instance.exports as {
      _start(): void;
      wasi_thread_start(thread: number, argument: number): void;
      bareapk_screen?(): number;
    };
    if (bareapk_screen) Atomics.store(words, word.screen, bareapk_screen());
    Atomics.add(words, word.begun, 1);
    if (isFirst) {
      _start();
      post({ type: "exit", turn: turn(), code: 0 });
      return;
    }
    for (;;) {
      Atomics.add(words, word.free, 1);
      const { thread, argument } = dequeue(words);
      wasi_thread_start(thread, argument);
    }
  } catch (error) {
    if (!(error instanceof Ended)) post({ type: "crash", turn: turn(), text: describe(error) });
  }
}

/**
 * Runs a function of the program and says whether it came back. A panic cannot unwind on this target, so this stands in the
 * place of `catch_unwind`. The stack of the program goes back to where it was.
 */
function attempts(own: () => WebAssembly.Exports): Call {
  return (entry: number, data: number): number => {
    const { __indirect_function_table: table, __stack_pointer: stack } = own() as {
      __indirect_function_table: WebAssembly.Table;
      __stack_pointer: WebAssembly.Global<"i32">;
    };
    const before = stack.value;
    try {
      table.get(entry)(data);
      return 1;
    } catch (error) {
      if (!isTrap(error)) throw error;
      stack.value = before;
      return 0;
    }
  };
}

/** A trap, or a stack that is used up. Browsers have different names for the second one. */
function isTrap(error: unknown): boolean {
  if (error instanceof WebAssembly.RuntimeError || error instanceof RangeError) return true;
  return error instanceof Error && error.name === "InternalError";
}

function describe(error: unknown): string {
  if (!(error instanceof Error)) return String(error);
  const words = `${error.name}: ${error.message}`;
  // Only Chromium begins the stack with the words.
  return error.stack?.startsWith(words) ? error.stack : `${words}\n${error.stack ?? ""}`;
}
