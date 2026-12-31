/**
 * Runs an app on the page and measures what a visitor feels:
 *
 *   node scripts/measure-app.ts [--browser chromium|firefox|webkit] [--program FILE] [--size 360x780] [--rest MS]
 *     [--touch X,Y] [--photo FILE.png] FOLDER APP.apk
 *
 * FOLDER is what `demo-files.ts` has made, with its list as `parts.json`. The answer is one line of JSON: the first picture after
 * the click and after the engine was ready, pictures of the app and of the page in a second, the times from a finger down or up to
 * the next picture, and the memory. `--touch` is a point in pixels of the app that shows when a finger is on it. An app that draws
 * always has no such times. The files come from this computer, so the download costs nothing here.
 */

import { readFileSync } from "node:fs";
import { parseArgs } from "node:util";
import type { Engine, Session } from "../src/demo/engine.ts";
import type { Parts } from "../src/demo/host/download.ts";
import type { Hear } from "../src/demo/host/index.ts";
import { type Kind, openLab } from "./lab.ts";

const APP = "/demo/session.apk";
/** Milliseconds in which pictures are counted. */
const SPAN = 3000;
const TOUCHES = 8;

type Asking = Session & { send(message: unknown): void };
interface Stats {
  frames: number;
  memory_bytes: number;
}
type Message =
  | { type: "ready" }
  | { type: "answer"; id: number; body: { Ok: Stats } | { Err: { message: string } } }
  | { type: "happened"; event: { event: string } };
declare const window: Window & { engineFor(parts: Parts, folder: URL, hear: Hear): Engine };

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    browser: { type: "string", default: "chromium" },
    program: { type: "string" },
    size: { type: "string", default: "360x780" },
    rest: { type: "string", default: "4000" },
    touch: { type: "string" },
    photo: { type: "string" },
  },
});
const [folder, apk] = positionals;
const [width = Number.NaN, height = Number.NaN] = values.size.split("x").map(Number);
const point = values.touch?.split(",").map(Number);
if (!folder || !apk || !(width > 0 && height > 0)) throw new Error("usage: measure-app.ts [options] FOLDER APP.apk");

const lab = await openLab({
  folder,
  kind: values.browser as Kind,
  program: values.program,
  size: { width, height },
  answer(path, reply) {
    if (path !== APP) return false;
    const bytes = readFileSync(apk);
    reply.writeHead(200, { "Cross-Origin-Resource-Policy": "same-origin", "Content-Length": bytes.length }).end(bytes);
    return true;
  },
});

interface Wish {
  parts: Parts;
  app: string;
  width: number;
  height: number;
  rest: number;
  span: number;
  touches: number;
  point: number[] | undefined;
}

async function measure({ parts, app, width, height, rest, span, touches, point }: Wish) {
  const canvas = document.getElementById("canvas") as HTMLCanvasElement;
  const phone = canvas.parentElement as HTMLElement;
  Object.assign(phone.style, { width: `${width}px`, height: `${height}px` });
  const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
  const waiting = new Map<number, (stats: Stats) => void>();
  let last = 1_000_000_000;
  let ready = 0;
  const engine = window.engineFor(parts, new URL("/demo/", location.href), (text) => {
    const message = JSON.parse(text) as Message;
    if (message.type === "ready") ready = performance.now();
    if (message.type === "answer" && "Ok" in message.body) waiting.get(message.id)?.(message.body.Ok);
  });
  const click = performance.now();
  const session = (await engine.start({
    canvas,
    under: document.getElementById("under") as HTMLCanvasElement,
    apk: new URL(app, location.href),
    dark: false,
    signal: new AbortController().signal,
    onProgress: () => {},
  })) as Asking;
  const first = performance.now();
  const ask = (body: object) =>
    new Promise<Stats>((resolve) => {
      last++;
      waiting.set(last, resolve);
      session.send({ type: "ask", id: last, body });
    });
  await pause(rest);

  let beats = 0;
  let counts = true;
  const beat = () => {
    beats++;
    if (counts) requestAnimationFrame(beat);
  };
  requestAnimationFrame(beat);
  const [before, from] = [await ask({ request: "stats" }), performance.now()];
  await pause(span);
  const [after, to] = [await ask({ request: "stats" }), performance.now()];
  counts = false;

  const perSecond = (count: number) => Math.round((count * 10_000) / (to - from)) / 10;
  const drawn = perSecond(after.frames - before.frames);
  const times: number[] = [];
  const [x, y] = point ?? [];
  for (let i = 0; x !== undefined && drawn < 1 && i < touches; i++) {
    const { frames } = await ask({ request: "stats" });
    const start = performance.now();
    void ask({ request: "pointer", action: i % 2 === 0 ? "down" : "up", id: 0, x, y, pressure: 1 });
    while ((await ask({ request: "stats" })).frames === frames) {
      if (performance.now() - start > 2000) throw new Error(`the app shows nothing for a touch at ${x},${y}`);
      await pause(1);
    }
    times.push(Math.round(performance.now() - start));
    await pause(600);
  }
  const { memory_bytes: memory } = await ask({ request: "stats" });
  return {
    first_after_click_ms: Math.round(first - click),
    first_after_ready_ms: Math.round(first - ready),
    app_pictures: drawn,
    page_pictures: perSecond(beats),
    touch_ms: times,
    canvas: `${canvas.width}x${canvas.height}`,
    memory_mb: Math.round(memory / 1e6),
    app: session.app.label,
  };
}

try {
  const rest = Number(values.rest);
  const wish = { parts: lab.parts, app: APP, width, height, rest, span: SPAN, touches: TOUCHES, point };
  const found = await lab.tab.evaluate(measure, wish);
  if (values.photo) {
    // WebKit without a window leaves the canvas out of its first photo.
    await lab.tab.screenshot();
    await lab.tab.waitForTimeout(200);
    await lab.tab.screenshot({ path: values.photo });
  }
  console.log(JSON.stringify({ browser: `${values.browser} ${lab.browser.version()}`, ...found }));
} finally {
  await lab.close();
}
