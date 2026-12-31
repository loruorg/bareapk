/**
 * Threads of the program in workers. A worker that waits hears nothing, so a new thread goes into a queue in shared memory, and
 * the next free worker takes it from there. The page makes more workers when there are not enough.
 */

import { calls } from "./calls.ts";
import { glCalls } from "./gl/thread.ts";
import { Views } from "./memory.ts";
import { type Kit, lock, type Post, QUEUE, unlock, word } from "./shared.ts";
import { type Call, Ended, wasi } from "./wasi.ts";

/** The first thread has no argument of its own. */
export const MAIN = 0;
/** WASI allows no more. */
const LAST_THREAD = 2 ** 29 - 1;

/** Puts a thread into the queue. False when too many wait there. */
export function enqueue(words: Int32Array, thread: number, argument: number): boolean {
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

/** The life of a worker. It returns only when a thread has ended the program. */
export function serve(kit: Kit, post: Post): void {
  const words = new Int32Array(kit.words);
  const views = new Views(kit.memory);
  const turn = () => Atomics.add(words, word.turn, 1);
  const spawn = (argument: number): number => {
    const thread = Atomics.add(words, word.lastThread, 1) + 1;
    if (thread > LAST_THREAD || !enqueue(words, thread, argument)) return -6;
    if (Atomics.load(words, word.waiting) > Atomics.load(words, word.idle)) post({ type: "grow" });
    return thread;
  };
  try {
    const instance: WebAssembly.Instance = new WebAssembly.Instance(kit.module, {
      env: { memory: kit.memory },
      wasi: { "thread-spawn": spawn },
      wasi_snapshot_preview1: wasi(kit, views, post, () => instance.exports) as WebAssembly.ModuleImports,
      bareapk: {
        ...calls(kit, views, post),
        ...glCalls(kit, post),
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
    for (;;) {
      Atomics.add(words, word.idle, 1);
      const { thread, argument } = dequeue(words);
      Atomics.sub(words, word.idle, 1);
      if (thread === MAIN) {
        _start();
        post({ type: "exit", turn: turn(), code: 0 });
        return;
      }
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
  return error instanceof Error ? (error.stack ?? `${error.name}: ${error.message}`) : String(error);
}
