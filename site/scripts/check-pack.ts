#!/usr/bin/env node
/**
 * Proves a pack of `demo-files.ts` as a visitor uses it: the first app of the list draws, its buttons take a tap, a swipe over
 * its middle changes the picture, and it lives through a mouse that moves over it, the wheel and two fingers. A pack without the
 * papers about its licenses fails. The check says how long the start took and how much the browser loaded.
 *
 *   node scripts/check-pack.ts FOLDER [chromium|firefox|webkit] [--browser PROGRAM] [--from URL] [--tap TEXT]... [--photos FOLDER]
 *
 * `--asked FILE` writes the names of the files that came after the first picture, for `--soon` of `demo-files.ts`.
 * `--room MB` is a browser that gives no more than this memory.
 * With `--from` the files come from there, for example from the server of the live page, and only the list from FOLDER. Firefox on
 * Linux has WebGL only when it finds a display, so it needs `xvfb-run -a` on a computer without one.
 */

import { mkdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import type { Engine, Session } from "../src/demo/engine.ts";
import type { Parts } from "../src/demo/host/download.ts";
import { type Kind, openLab } from "./lab.ts";
import { faultsOf, visitOf } from "./wire.ts";

/** A picture of an app has more colors than a screen with one color and a border. */
const COLORS = 8;
/** This part of all pixels changes at least when an app follows a finger, more than without one. */
const CHANGED = 0.02;
/** Nobody may publish the platform without these. */
const PAPERS = ["licenses/platform.md", "licenses/core-sources.tar.gz"];
/** How long an app may need until it shows a button, or a picture that no longer moves. */
const PATIENCE = 20_000;

interface Node {
  readonly text?: string;
  readonly description?: string;
  readonly bounds: { left: number; top: number; right: number; bottom: number };
  readonly children?: readonly Node[];
}
interface Running extends Session {
  ask(body: { request: "view_tree" }): Promise<{ Ok?: { windows: readonly Node[] } }>;
}
declare const window: { engineFor(parts: Parts, folder: URL): Engine; session: Running; end?: string } & Window;

const { positionals, values } = parseArgs({
  allowPositionals: true,
  options: {
    browser: { type: "string" },
    from: { type: "string" },
    tap: { type: "string", multiple: true, default: [] },
    photos: { type: "string" },
    asked: { type: "string" },
    room: { type: "string" },
  },
});
const [folder, kind = "chromium"] = positionals;
const isKind = (word: string): word is Kind => ["chromium", "firefox", "webkit"].includes(word);
if (!folder || !isKind(kind)) throw new Error("usage: node scripts/check-pack.ts FOLDER [chromium|firefox|webkit]");

const lab = await openLab({ folder, kind, program: values.browser });
const { tab } = lab;
const { program } = lab.parts;
const maximum = values.room ? (Number(values.room) << 20) >> 16 : program.memory.maximum;
const parts: Parts = { ...lab.parts, program: { ...program, memory: { ...program.memory, maximum } } };
const [app] = parts.apps;
if (!app) throw new Error("the pack has no app");

const all = new Set([parts.program.url, ...parts.files.map((file) => file.url), ...parts.apps.map((each) => each.url)]);
let loaded = 0;
let requests = 0;
const later = new Map(parts.files.filter((file) => file.later).map((file) => [file.url, file.name]));
const asked = new Set<string>();
tab.on("response", (reply) => {
  const { pathname } = new URL(reply.url());
  const name = decodeURIComponent(pathname.split("/").at(-1) ?? "");
  if (!all.has(name)) return;
  const file = later.get(name);
  if (file) asked.add(file);
  requests += 1;
  loaded += Number(reply.headers()["content-length"] ?? 0);
});
const megabytes = () => `${(loaded / 1e6).toFixed(2)} MB in ${requests} files`;

let wrong = 0;
const check = (name: string, isRight: boolean, found: unknown) => {
  if (!isRight) wrong += 1;
  console.log(`${isRight ? "ok   " : "WRONG"} ${name}: ${found}`);
};

/** Whether a file of the pack is there with all its bytes, in the folder or on the server. */
async function isWhole({ url, size }: { url: string; size: number }): Promise<boolean> {
  if (!values.from) return statSync(join(folder as string, url), { throwIfNoEntry: false })?.size === size;
  const answer = await fetch(new URL(url, values.from));
  return answer.ok && (await answer.arrayBuffer()).byteLength === size;
}

let photos = 0;
if (values.photos) mkdirSync(values.photos, { recursive: true });

/** Takes a photo of the page: the number of its colors, and the part of its pixels that is not as in the photo before it. */
async function look(name?: string): Promise<{ colors: number; changed: number }> {
  const phone = tab.locator("#phone");
  // WebKit gives the picture before this one when nobody has looked for a while.
  if (kind === "webkit") {
    await phone.screenshot();
    await tab.waitForTimeout(200);
  }
  const shot = await phone.screenshot();
  if (values.photos && name)
    writeFileSync(join(values.photos, `${kind}-${++photos}-${name.replace(/\W+/g, "-")}.png`), shot);
  return tab.evaluate(async (base64) => {
    const bytes = Uint8Array.from(atob(base64), (letter) => letter.charCodeAt(0));
    const bitmap = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
    const context = new OffscreenCanvas(bitmap.width, bitmap.height).getContext("2d");
    if (!context) throw new Error("the browser gives no canvas to look at the picture");
    context.drawImage(bitmap, 0, 0);
    const now = new Uint32Array(context.getImageData(0, 0, bitmap.width, bitmap.height).data.buffer);
    const memory = window as { before?: Uint32Array };
    const before = memory.before ?? now;
    memory.before = now;
    return { colors: new Set(now).size, changed: now.filter((pixel, i) => pixel !== before[i]).length / now.length };
  }, shot.toString("base64"));
}

/** Where the app shows this text, in pixels of the page. */
async function placeOf(text: string): Promise<{ x: number; y: number }> {
  const until = Date.now() + PATIENCE;
  for (;;) {
    const answer = await tab.evaluate(() => window.session.ask({ request: "view_tree" }));
    const all = [...(answer.Ok?.windows ?? [])];
    for (const node of all) all.push(...(node.children ?? []));
    const node = all.find((one) => one.text === text || one.description === text);
    // The lab shows two pixels of the app for each one of CSS.
    if (node) return { x: (node.bounds.left + node.bounds.right) / 4, y: (node.bounds.top + node.bounds.bottom) / 4 };
    if (Date.now() > until) throw new Error(`the app shows no "${text}"`);
    await tab.waitForTimeout(150);
  }
}

/** Waits until the app has loaded all it needs for its picture and moves nothing. */
async function rest(): Promise<number> {
  const until = Date.now() + PATIENCE;
  let { changed } = await look();
  while (Date.now() < until) {
    await tab.waitForTimeout(700);
    ({ changed } = await look());
    if (changed === 0) break;
  }
  return changed;
}

/** Two fingers that go apart. No browser of Playwright has a call for them, so the page itself makes the events. */
const pinch = () =>
  tab.evaluate(async () => {
    const canvas = document.getElementById("canvas") as HTMLCanvasElement;
    // Fingers that are not real cannot be captured.
    canvas.setPointerCapture = () => {};
    const box = canvas.getBoundingClientRect();
    const tell = (type: string, id: number, x: number) =>
      canvas.dispatchEvent(
        new PointerEvent(type, {
          pointerId: 100 + id,
          pointerType: "touch",
          isPrimary: id === 0,
          clientX: box.left + x,
          clientY: box.top + 360,
          bubbles: true,
          cancelable: true,
        }),
      );
    for (const [id, x] of [150, 210].entries()) tell("pointerdown", id, x);
    for (let i = 1; i <= 10; i++) {
      tell("pointermove", 0, 150 - i * 8);
      tell("pointermove", 1, 210 + i * 8);
      await new Promise((done) => setTimeout(done, 16));
    }
    for (const [id, x] of [70, 290].entries()) tell("pointerup", id, x);
  });

/** A percentage for people. */
const share = (part: number) => `${(part * 100).toFixed(1)}%`;

try {
  console.log(`${kind} ${lab.browser.version()}`);
  for (const name of PAPERS) {
    const paper = parts.papers.find((part) => part.name === name);
    check(name, paper !== undefined && (await isWhole(paper)), paper?.url ?? "not in the pack");
  }
  if (values.from) {
    const faults = await faultsOf(visitOf(parts), new URL(values.from), "GET");
    check(
      "the server sends the files as they were packed",
      faults.length === 0,
      faults[0] ?? "twice, from storage and cache",
    );
  }
  const bare = parts.apps.filter((each) => !each.license).map((each) => each.name);
  check("each app has its license", bare.length === 0, bare.length === 0 ? `${parts.apps.length} apps` : bare);
  const took = await tab.evaluate(
    async ([list, apk, from]) => {
      const base = new URL(from ?? "/demo/", location.href);
      const began = performance.now();
      const session = await window.engineFor(list, base).start({
        canvas: document.getElementById("canvas") as HTMLCanvasElement,
        under: document.getElementById("under") as HTMLElement,
        apk: new URL(apk, base),
        dark: false,
        signal: new AbortController().signal,
        onProgress: () => {},
      });
      window.session = session as Running;
      void session.ended.then((end) => {
        window.end = end.by === "error" ? end.error.message : end.by;
      });
      return performance.now() - began;
    },
    [parts, app.url, values.from] as const,
  );
  check("the app starts", true, `${Math.round(took)} ms, ${megabytes()}`);
  // The first picture of an app can be the one before its content, and this one can move for ever.
  await tab.waitForTimeout(2500);
  const { colors } = await look("start");
  check("it draws", colors >= COLORS, `${colors} colors`);
  for (const text of values.tap) {
    const { x, y } = await placeOf(text);
    await tab.mouse.click(x, y);
    await tab.waitForTimeout(700);
    const { changed } = await look(text);
    check(`a tap on "${text}" changes the picture`, changed >= CHANGED, `${share(changed)} of it`);
  }
  const quiet = await rest();
  await tab.mouse.move(110, 360);
  await tab.mouse.down();
  await tab.mouse.move(270, 370, { steps: 12 });
  await tab.waitForTimeout(300);
  const held = await look("held");
  await tab.mouse.up();
  await tab.waitForTimeout(700);
  const after = await look("swiped");
  const changed = Math.max(held.changed, after.changed);
  check("a swipe changes it", changed >= quiet + CHANGED, `${share(changed)}, without a finger ${share(quiet)}`);
  for (const [x, y] of [
    [20, 20],
    [180, 200],
    [180, 660],
    [340, 40],
    [180, 360],
  ] as const) {
    await tab.mouse.move(x, y, { steps: 5 });
    await tab.waitForTimeout(60);
  }
  await tab.mouse.wheel(0, 300);
  await tab.waitForTimeout(200);
  await tab.mouse.wheel(0, -300);
  await tab.mouse.move(390, 800);
  await pinch();
  await tab.waitForTimeout(700);
  const pinched = await look("pinched");
  console.log(`      two fingers changed ${share(pinched.changed)} of the picture`);
  const end = await tab.evaluate(() => window.end);
  check("it still runs after a hover, the wheel and two fingers", end === undefined, end ?? megabytes());
  await tab.evaluate(() => window.session.stop());
} catch (error) {
  check("no error", false, error);
} finally {
  await lab.close();
}
if (values.asked) writeFileSync(values.asked, `${JSON.stringify([...asked], null, 2)}\n`);
process.exitCode = wrong === 0 ? 0 : 1;
