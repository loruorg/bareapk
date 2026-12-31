/**
 * Finds the files that an app needs for its first picture, in their order, with a real start in a browser:
 *
 *   node scripts/demo-files.ts --quick --later '**' ... --out TRIAL --list TRIAL/parts.json
 *   node scripts/first-files.ts TRIAL [PROGRAM OF THE BROWSER] > first.json
 *   node scripts/demo-files.ts --first first.json ...
 *
 * In the trial each file comes only when the program asks for it, so the requests are the list.
 */

import { openLab } from "./lab.ts";

const [folder, program] = process.argv.slice(2);
if (!folder) throw new Error("usage: node scripts/first-files.ts TRIAL [PROGRAM OF THE BROWSER]");
/** An app that has no picture by then has a fault. */
const PATIENCE = 60_000;

const asked: string[] = [];
const lab = await openLab({
  folder,
  program,
  answer(path) {
    asked.push(path);
    return false;
  },
});
const { tab, parts } = lab;
const [app] = parts.apps;
if (!app) throw new Error("the trial has no app");
const names = new Map(parts.files.map((part) => [`/demo/${part.url}`, part]));
const early = [...names.values()].filter((part) => !part.later);
if (early.length > 0) throw new Error("the trial needs --later '**', else its first files tell nothing");
try {
  const start = tab.evaluate(
    async ([list, apk]) => {
      const { engineFor } = window as unknown as typeof import("../src/demo/host/index.ts");
      const base = new URL("/demo/", location.href);
      const session = await engineFor(list, base).start({
        canvas: document.getElementById("canvas") as HTMLCanvasElement,
        under: document.getElementById("under") as HTMLCanvasElement,
        apk: new URL(apk, base),
        dark: false,
        signal: new AbortController().signal,
        onProgress() {},
      });
      return session.app.label;
    },
    [parts, app.url] as const,
  );
  const late = new Promise<never>((_, no) => setTimeout(() => no(new Error("no picture")), PATIENCE).unref());
  const label = await Promise.race([start, late]);
  const first = asked.flatMap((path) => names.get(path)?.name ?? []);
  console.error(`${label} needs ${first.length} of ${parts.files.length} files for its first picture`);
  console.log(JSON.stringify([...new Set(first)], null, 2));
} finally {
  await lab.close();
}
