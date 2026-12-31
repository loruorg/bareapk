/**
 * Packs the files of the demo: each one with a hash in its name and compressed, and the list that the engine reads.
 *
 *   node scripts/demo-files.ts --program bareapk.wasm --file /image=FOLDER [--later PATTERN]... --app APK... --out FOLDER
 *
 * `--start /image` lets the program make the start image of that platform folder first. The image fits only this program.
 * `--later '/image/*.parts/*'` marks files that a browser loads only when the program asks for them.
 * `--app some.apk,LICENSE` puts the license of an app beside it.
 * `--quick` is for tests: it packs in seconds, and the files are larger.
 * The files go to `--out`, and the list to `src/demo/parts.json`. The names never repeat with other bytes, so a server may tell
 * browsers to keep them for ever. All files except the apps are Brotli, so the server must send `Content-Encoding: br` for them.
 */

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, extname, join, matchesGlob, relative, resolve, sep } from "node:path";
import { parseArgs } from "node:util";
import { brotliCompressSync, constants } from "node:zlib";
import type { Part, Parts } from "../src/demo/host/download.ts";
import { memoryLimits } from "../src/demo/host/memory.ts";
import { digestOf } from "../src/demo/host/node/files.ts";

const { values } = parseArgs({
  options: {
    program: { type: "string" },
    file: { type: "string", multiple: true, default: [] },
    start: { type: "string" },
    later: { type: "string", multiple: true, default: [] },
    app: { type: "string", multiple: true, default: [] },
    out: { type: "string" },
    quick: { type: "boolean", default: false },
    list: { type: "string", default: new URL("../src/demo/parts.json", import.meta.url).pathname },
  },
});
const { program, out } = values;
if (!program || !out) throw new Error("usage: demo-files.ts --program FILE --out FOLDER [--file NAME=PATH]...");
const folder = resolve(out);
mkdirSync(folder, { recursive: true });

/** Brotli's level for tests. */
const QUICK = 3;

function brotli(bytes: Uint8Array): Uint8Array {
  const { BROTLI_PARAM_QUALITY, BROTLI_PARAM_LGWIN, BROTLI_PARAM_SIZE_HINT, BROTLI_MAX_QUALITY } = constants;
  return brotliCompressSync(bytes, {
    params: {
      [BROTLI_PARAM_QUALITY]: values.quick ? QUICK : BROTLI_MAX_QUALITY,
      // Browsers read no larger window.
      [BROTLI_PARAM_LGWIN]: 24,
      [BROTLI_PARAM_SIZE_HINT]: bytes.length,
    },
  });
}

/** Writes a file under a name of its own. */
function put(name: string, bytes: Uint8Array, isPacked: boolean): Pick<Part, "url" | "size" | "wire"> {
  const hash = createHash("sha256").update(bytes).digest("hex").slice(0, 12);
  const end = extname(name);
  const url = `${basename(name, end).replace(/[^\w-]+/g, "-")}.${hash}${end}`;
  const sent = isPacked ? brotli(bytes) : bytes;
  writeFileSync(join(folder, url), sent);
  return { url, size: bytes.length, wire: sent.length };
}

function filesOf(pair: string): [string, string][] {
  const at = pair.indexOf("=");
  if (at < 1) throw new Error(`"${pair}" needs the form NAME=PATH`);
  const [name, path] = [pair.slice(0, at).replace(/\/$/, ""), resolve(pair.slice(at + 1))];
  if (!statSync(path).isDirectory()) return [[name, path]];
  return readdirSync(path, { recursive: true, withFileTypes: true })
    .filter((entry) => !entry.isDirectory())
    .map((entry) => join(entry.parentPath, entry.name))
    .sort()
    .map((file) => [`${name}/${relative(path, file).split(sep).join("/")}`, file]);
}

/** Runs the program in Node to make its start image, and gives the files of it. */
function startImage(platform: string, folder: string): [string, string][] {
  const host = new URL("../src/demo/host/node/run.ts", import.meta.url).pathname;
  const files = values.file.flatMap((pair) => ["--file", pair]);
  const { status, stderr } = spawnSync(
    process.execPath,
    [host, ...files, "--out", folder, resolve(program as string), "image", platform],
    { encoding: "utf8", maxBuffer: 1 << 28 },
  );
  if (status !== 0) throw new Error(`the program makes no start image: ${stderr.slice(-2000)}`);
  const made = filesOf(`${platform}=${join(folder, platform)}`);
  if (made.length === 0) throw new Error("the program has written no start image");
  return made;
}

const isLater = (name: string) => values.later.some((pattern) => matchesGlob(name, pattern));
const bytes = readFileSync(program);
const made = mkdtempSync(join(tmpdir(), "bareapk-start-"));
const image = values.start ? startImage(values.start.replace(/\/$/, ""), made) : [];
const list: Parts = {
  program: {
    name: "program",
    ...put("bareapk.wasm", bytes, true),
    memory: memoryLimits(bytes),
    digest: digestOf(bytes),
  },
  files: [...values.file.flatMap(filesOf), ...image].map(([name, path]) => ({
    name,
    ...put(name, readFileSync(path), true),
    ...(isLater(name) ? { later: true } : {}),
  })),
  apps: values.app.map((pair) => {
    const [path = "", license] = pair.split(",");
    const text = license ? { license: put(`${basename(path)}.txt`, readFileSync(license), false).url } : {};
    return { name: basename(path), ...put(path, readFileSync(path), false), ...text };
  }),
};
rmSync(made, { recursive: true });
writeFileSync(values.list, `${JSON.stringify(list, null, 2)}\n`);

const megabytes = (parts: readonly Part[], what: "size" | "wire") =>
  (parts.reduce((sum, part) => sum + part[what], 0) / 1e6).toFixed(2);
const later = list.files.filter((part) => part.later);
const first = [list.program, ...list.files.filter((part) => !part.later)];
console.log(`program       ${megabytes([list.program], "size")} MB, ${megabytes([list.program], "wire")} MB packed`);
console.log(
  `first visit   ${megabytes(first, "size")} MB, ${megabytes(first, "wire")} MB packed, ${first.length} files`,
);
console.log(
  `when asked    ${megabytes(later, "size")} MB, ${megabytes(later, "wire")} MB packed, ${later.length} files`,
);
for (const app of list.apps) console.log(`${app.name} ${megabytes([app], "size")} MB as ${app.url}`);
