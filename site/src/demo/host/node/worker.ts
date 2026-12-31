/** A worker of Node with threads of the program. */

import { parentPort } from "node:worker_threads";
import type { FromThread, Kit } from "../shared.ts";
import { serve } from "../threads.ts";

const port = parentPort;
if (!port) throw new Error("this file runs only as a worker");
port.once("message", (kit: Kit) => serve(kit, (message: FromThread) => port.postMessage(message)));
