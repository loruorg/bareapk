/** A worker of the page with threads of the program. */

import type { FromThread, Kit } from "./shared.ts";
import { serve } from "./threads.ts";

self.onmessage = ({ data }: MessageEvent<Kit>) =>
  serve(data, (message: FromThread, transfer = []) => self.postMessage(message, { transfer }));
