#!/usr/bin/env node
/**
 * The demo in a browser in the place of `bareapk session`, so that the scripts of `tests/apps` use an app as a visitor does:
 *
 *   bareapk --session-program session-browser.ts --image FOLDER ...
 *
 * The platform folder is what `demo-files.ts` has made, with the list `parts.json` in it. The canvas has the size that the
 * controller wants. Playwright's own Chromium shows it, or the one of the computer when that is missing.
 */

import { existsSync, readFileSync } from "node:fs";
import type { Engine, Session } from "../src/demo/engine.ts";
import type { Parts } from "../src/demo/host/download.ts";
import { framesOf, startOf, toBytes } from "../src/demo/host/node/frames.ts";
import { openLab } from "./lab.ts";

/** Where the server of the lab has the app of this session. */
const APP = "/demo/session.apk";
/** Numbers of the controller begin here. The page counts its own questions from 1. */
const OWN = 1_000_000_000;
/** The lab shows two pixels of the app for each one of CSS. */
const SCALE = 2;
const SYSTEM_BROWSER = "/usr/bin/chromium";

interface Tools {
  engineFor(parts: Parts, folder: URL, hear: (text: string, payload: Uint8Array) => void): Engine;
  session: Promise<Session & { send(message: unknown): void }>;
  hear(text: string, payload: string): Promise<void>;
  gone(reason: string): Promise<void>;
}
declare const window: Tools & Window;

const frames = framesOf(process.stdin);
const { options } = startOf((await frames.next()).value ?? undefined);
const [apk] = options.apks;
if (!apk || options.apks.length > 1) throw new Error("the page takes an app in one file");
const { width = 1080, height = 2400 } = options.display ?? {};
const size = { width: Math.round(width / SCALE), height: Math.round(height / SCALE) };

const { tab, parts, close } = await openLab({
  folder: options.image,
  size,
  program: existsSync(SYSTEM_BROWSER) ? SYSTEM_BROWSER : undefined,
  answer(path, reply) {
    if (path !== APP) return false;
    const bytes = readFileSync(apk);
    reply.writeHead(200, { "Cross-Origin-Resource-Policy": "same-origin", "Content-Length": bytes.length }).end(bytes);
    return true;
  },
});

let isOver = false;
async function end(code: number): Promise<void> {
  if (isOver) return;
  isOver = true;
  await close();
  process.stdout.end(() => process.stderr.end(() => process.exit(code)));
}

/** The controller knows its own numbers only. */
function told(text: string): string | undefined {
  const message = JSON.parse(text) as { type: string; id?: number };
  if (message.type !== "answer" || message.id === undefined) return text;
  return message.id < OWN ? undefined : JSON.stringify({ ...message, id: message.id - OWN });
}

await tab.exposeFunction("hear", (text: string, payload: string) => {
  const own = told(text);
  if (own !== undefined) process.stdout.write(toBytes({ text: own, payload: Buffer.from(payload, "base64") }));
});
await tab.exposeFunction("gone", (reason: string) => {
  process.stderr.write(`${reason}\n`);
  void end(reason === "" ? 0 : 134);
});
tab.on("console", (message) => process.stderr.write(`${message.text()}\n`));
tab.on("pageerror", (error) => process.stderr.write(`${error.stack ?? error.message}\n`));
tab.on("crash", () => void end(134));

await tab.evaluate(
  ([list, app, box]) => {
    const phone = document.getElementById("phone") as HTMLElement;
    Object.assign(phone.style, { width: `${box.width}px`, height: `${box.height}px` });
    const base64 = (bytes: Uint8Array) => {
      let text = "";
      for (let at = 0; at < bytes.length; at += 32768) text += String.fromCharCode(...bytes.subarray(at, at + 32768));
      return btoa(text);
    };
    const engine = window.engineFor(list, new URL("/demo/", location.href), (text, payload) => {
      void window.hear(text, base64(payload));
    });
    window.session = engine.start({
      canvas: document.getElementById("canvas") as HTMLCanvasElement,
      under: document.getElementById("under") as HTMLCanvasElement,
      apk: new URL(app, location.href),
      dark: false,
      signal: new AbortController().signal,
      onProgress: () => {},
    }) as Tools["session"];
    window.session
      .then((session) => session.ended)
      .then(
        (end) => window.gone(end.by === "error" ? end.error.message : ""),
        (error: Error) => window.gone(error.message),
      );
  },
  [parts, APP, size] as const,
);

for await (const { text } of frames) {
  const message = JSON.parse(text) as { id: number };
  await tab
    .evaluate(async (asked) => (await window.session).send(asked), { ...message, id: message.id + OWN })
    .catch((error: Error) => process.stderr.write(`${error.message}\n`));
}
await end(0);
