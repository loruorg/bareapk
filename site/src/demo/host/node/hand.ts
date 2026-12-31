/** Workers of Node for a machine. */

import { Worker } from "node:worker_threads";
import type { Surroundings } from "../machine.ts";
import type { FromThread } from "../shared.ts";

export const hand: Surroundings["hand"] = (hear, fail) => {
  const worker = new Worker(new URL("./worker.ts", import.meta.url));
  worker.on("message", (message: FromThread) => hear(message));
  worker.on("error", (error) => fail(error instanceof Error ? error.message : String(error)));
  return { start: (kit) => worker.postMessage({ kit, gl: undefined }), end: () => worker.terminate() };
};
