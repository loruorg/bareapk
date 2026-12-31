#!/usr/bin/env node
/**
 * Proves what a visitor sees with an own APK: each file runs or ends with one plain sentence, and the page works after it.
 *
 *   node scripts/check-own.ts FOLDER [chromium|firefox|webkit] [--browser PROGRAM] --good GOOD.apk FILE.apk=EXPECTED...
 *
 * FOLDER is a pack of `demo-files.ts`. EXPECTED is `runs` or the kind of the error, with a part of its text when that matters:
 * `letter.apk=apk`, `chess.apk=needs:machine code`. The good app starts again after each file, on the same canvas.
 */

import { readFileSync } from "node:fs";
import type { ServerResponse } from "node:http";
import { basename } from "node:path";
import { parseArgs } from "node:util";
import type { End, Engine, Session } from "../src/demo/engine.ts";
import type { Parts } from "../src/demo/host/download.ts";
import { type Kind, openLab } from "./lab.ts";

/** What a page can say about one file. */
const LONGEST = 160;
/** A start that has not ended by then stands still. */
const PATIENCE = 40_000;

interface Tools {
  engineFor(parts: Parts, folder: URL): Engine;
  engine: Engine;
  /** Starts an app and says how that ended, in one line. */
  go(number: number): Promise<string>;
  session?: Session | undefined;
  files: Map<number, File>;
}
declare const window: Tools & Window;

const { positionals, values } = parseArgs({
  allowPositionals: true,
  options: { browser: { type: "string" }, good: { type: "string" } },
});
const [folder, ...words] = positionals;
const kind = (["chromium", "firefox", "webkit"] as const).find((word) => words.includes(word)) ?? ("chromium" as Kind);
const { good } = values;
if (!folder || !good)
  throw new Error("usage: node scripts/check-own.ts FOLDER [BROWSER] --good APK FILE.apk=EXPECTED...");
const cases = words.filter((word) => word !== kind).map((word) => [word.split("=")[0], word.split("=")[1]] as const);
const paths = [good, ...cases.map(([path = ""]) => path)];

const lab = await openLab({
  folder,
  kind,
  program: values.browser,
  answer(path: string, reply: ServerResponse) {
    const file = paths[Number(/^\/own\/(\d+)$/.exec(path)?.[1] ?? Number.NaN)];
    if (file === undefined) return false;
    const bytes = readFileSync(file);
    reply.writeHead(200, { "Cross-Origin-Resource-Policy": "same-origin", "Content-Length": bytes.length }).end(bytes);
    return true;
  },
});
const { tab, parts } = lab;

let wrong = 0;
const check = (name: string, isRight: boolean, found: unknown) => {
  if (!isRight) wrong += 1;
  console.log(`${isRight ? "ok   " : "WRONG"} ${name}: ${found}`);
};
tab.on("pageerror", (error) => check("no error in the page", false, error.message));

const go = (number: number) =>
  Promise.race([
    tab.evaluate((i) => window.go(i), number),
    new Promise<string>((resolve) => setTimeout(() => resolve("stands still"), PATIENCE).unref()),
  ]);

try {
  console.log(`${kind} ${lab.browser.version()}`);
  await tab.evaluate((list) => {
    window.engine = window.engineFor(list, new URL("/demo/", location.href));
    window.files = new Map();
    const say = (end: End) =>
      end.by === "error" ? `${end.error.kind}: ${end.error.detail}` : `ended by the ${end.by}`;
    window.go = async (number) => {
      const answer = await fetch(`/own/${number}`);
      const apk = window.files.get(number) ?? new File([await answer.arrayBuffer()], "own.apk");
      window.files.set(number, apk);
      try {
        window.session = await window.engine.start({
          canvas: document.getElementById("canvas") as HTMLCanvasElement,
          under: document.getElementById("under") as HTMLElement,
          apk,
          dark: false,
          signal: new AbortController().signal,
          onProgress: () => {},
        });
      } catch (error) {
        const { kind, detail, name, message } = error as Error & { kind?: string; detail?: string };
        return `${kind ?? name}: ${detail ?? message}`;
      }
      // An app that cannot live here ends in its first moments.
      const life = new Promise<undefined>((resolve) => setTimeout(resolve, 1500));
      const end = await Promise.race([window.session.ended, life]);
      return end ? say(end) : `runs: ${window.session.app.label}`;
    };
  }, parts);

  const first = await go(0);
  check("the good app", first.startsWith("runs"), first);
  const [before, after] = await Promise.all([
    tab.evaluate(async () => {
      const end = await window.session?.ended;
      return end?.by === "error" ? end.error.message : `ended by the ${end?.by}`;
    }),
    go(0),
  ]);
  check("a second app ends the one that runs", before === "ended by the page" && after.startsWith("runs"), [
    before,
    after,
  ]);
  const both = await Promise.all([go(0), go(0)]);
  check("of two starts the last one stays", both[0].startsWith("AbortError") && both[1].startsWith("runs"), both);
  for (const [i, [path = "", expected = "runs"]] of cases.entries()) {
    await tab.evaluate(() => window.session?.stop());
    const began = Date.now();
    const said = await go(i + 1);
    const [wantedKind = "", text = ""] = expected.split(":");
    const isPlain = !/\n|0x[0-9a-f]{6}|panicked|java\.|\{/.test(said) && said.length <= LONGEST;
    const isRight = said.startsWith(wantedKind) && said.includes(text) && isPlain;
    check(`${basename(path)} after ${((Date.now() - began) / 1000).toFixed(1)} s`, isRight, said);
    await tab.evaluate(() => window.session?.stop());
    const again = await go(0);
    if (!again.startsWith("runs")) check(`the good app after ${basename(path)}`, false, again);
  }
} finally {
  await lab.close();
}
console.log(wrong === 0 ? "all files are right" : `${wrong} points are wrong`);
process.exit(wrong === 0 ? 0 : 1);
