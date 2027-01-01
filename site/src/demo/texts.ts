import type { EngineError, Missing } from "./engine";
import type { Cut } from "./mark";

/** Bytes as a visitor reads them. */
export const megabytes = (bytes: number) => {
  const value = bytes / 1_000_000;
  return `${value < 10 ? value.toFixed(1) : Math.round(value)}\u00a0MB`;
};

export const readyText = (bytes: number) =>
  `A real Android app, in this browser. ${megabytes(bytes)} to download before it starts, and nothing to install.`;

const lacks: Record<Missing, string> = {
  webassembly: "WebAssembly",
  threads: "threads for WebAssembly",
  isolation: "memory that threads can share",
  simd: "the vector instructions of WebAssembly",
  memory: "enough memory for one page",
  canvas: "a canvas that a thread can draw on",
  webgl: "WebGL 2 (look for hardware acceleration in its settings)",
};

export const missingText = (missing: Missing[]) => {
  const names = [...new Set(missing.map((name) => lacks[name]))];
  const list = names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)}` : names[0];
  return `This browser cannot run the app here, because it lacks ${list}. A current Chrome, Edge, Firefox or Safari can.`;
};

export const fileText = "Let go, and it runs here. The file stays in this browser.";

export const cutText = ({ app, isFile }: Cut) => {
  const what = `Your browser closed this page while ${app} was running, and loaded it again.`;
  return isFile ? `${what} Open the file again to try once more.` : `${what} You can start it once more.`;
};

/** Names that a maker of apps knows. All else from inside of the engine goes to the console only. */
const READABLE = /^([A-Z][A-Za-z]*(Exception|Error)|it gave no reason)$/;

/** What happened, and what the visitor can do. `app` is the name of the app or of the file. */
export function errorText({ kind, detail }: EngineError, app: string, hasFilm: boolean): string {
  switch (kind) {
    case "network":
      return "The download stopped. Check your connection and go on. What is here already is not loaded again.";
    case "memory":
      return `This browser has too little memory left for ${app}. Close other tabs and try again.`;
    case "apk":
      return `${app} cannot run: ${detail}.`;
    case "needs":
      if (detail === "WebGL 2")
        return `${app} needs WebGL 2, and this browser gave none. Look for hardware acceleration in its settings.`;
      if (detail === "a newer Android") return `${app} needs a newer Android than the one here.`;
      return `${app} needs ${detail}. BareAPK has that on a computer, but not in a browser.`;
    case "picture":
      return `${app} runs, but this browser shows nothing of its 3D graphics.`;
    case "crash":
      if (hasFilm) return "This browser cannot run it yet. Here is a recording.";
      if (detail.startsWith("no answer")) return `${app} did not start: ${detail}. Try it again.`;
      return READABLE.test(detail)
        ? `${app} stopped with an error (${detail}).`
        : `${app} stopped, because BareAPK had an error.`;
  }
}
