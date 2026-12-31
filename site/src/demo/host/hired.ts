/** Workers of the page. Their scripts come over the network, so one that does not come is tried again, as the files are. */

import { EngineError } from "../engine.ts";

/** The first word of each worker: its script is there. */
export interface Here {
  readonly type: "here";
}

/** Milliseconds before each new try. */
const PAUSES = [300, 1000, 3000];

export interface Listener<From> {
  hear(message: From): void;
  /** The worker has broken. The text is empty when its script did not come. */
  fail(text: string): void;
}

/** What a visitor hears about a worker that has broken. */
export function broken(text: string): EngineError {
  return text ? new EngineError("crash", text) : new EngineError("network", "a script of the demo did not arrive");
}

export class Hired<To, From> {
  readonly #make: () => Worker;
  #worker: Worker | undefined;
  #isHere = false;
  #isOver = false;
  #tries = 0;
  /** These wait for the script, because what goes along with a message can go only once. */
  readonly #letters: { message: To; transfer: Transferable[] }[] = [];
  #listener: Listener<From> | undefined;
  #problem: string | undefined;

  constructor(make: () => Worker) {
    this.#make = make;
    this.#begin();
  }

  /** From now on this one hears the worker. It also hears of a script that did not come before, after new tries. */
  listen(listener: Listener<From>): void {
    this.#listener = listener;
    const problem = this.#problem;
    if (problem === undefined) return;
    if (problem) {
      queueMicrotask(() => listener.fail(problem));
      return;
    }
    this.#problem = undefined;
    this.#tries = 0;
    this.#begin();
  }

  send(message: To, transfer: Transferable[] = []): void {
    if (this.#isHere) this.#worker?.postMessage(message, transfer);
    else this.#letters.push({ message, transfer });
  }

  end(): void {
    this.#isOver = true;
    this.#worker?.terminate();
  }

  #begin(): void {
    const worker = this.#make();
    this.#worker = worker;
    worker.onmessage = ({ data }: MessageEvent<From | Here>) => {
      if (!isHere(data)) {
        this.#listener?.hear(data);
        return;
      }
      this.#isHere = true;
      for (const { message, transfer } of this.#letters.splice(0)) worker.postMessage(message, transfer);
    };
    worker.onerror = (event) => {
      if (this.#isHere) {
        this.#fail(event.message || "a worker stopped without a reason");
        return;
      }
      worker.terminate();
      const pause = PAUSES[this.#tries++];
      if (pause === undefined) this.#fail("");
      else setTimeout(() => this.#isOver || this.#begin(), pause);
    };
  }

  #fail(text: string): void {
    this.#problem = text;
    this.#listener?.fail(text);
  }
}

function isHere(message: unknown): message is Here {
  return (message as Partial<Here> | undefined)?.type === "here";
}
