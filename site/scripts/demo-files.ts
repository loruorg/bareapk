/**
 * Packs the files of the demo: each one with a hash in its name and compressed, and the list that the engine reads.
 *
 *   node scripts/demo-files.ts --program bareapk.wasm --file /image=FOLDER [--later PATTERN]... --app APK... --out FOLDER
 *
 * `--start /image` lets the program make the start image of that platform folder first. The image fits only this program.
 * `--later '/image/some/*'` marks files that a browser loads only when the program asks for them, in place of the usual ones.
 * `--first LIST` has the names of the files that a visitor loads before the first picture, in their order, from `first-files.ts`.
 * All other files of the platform come when they are asked for, and those in the list of `--soon`, from `check-pack.ts --asked`,
 * after the first picture without a question.
 * `--app some.apk,LICENSE` puts the license of an app beside it.
 * `--quick` is for tests: it packs in seconds, and the files are larger.
 * The folder `licenses` beside the platform goes into the list as `papers`, for links on the page.
 * A pack may be published only when its platform folder comes from `cargo xtask web-platform` and each app has its license. Others
 * are for tests, and `demo-upload.ts` refuses them.
 * The files go to `--out`, and the list to `src/demo/parts.json`. The names never repeat with other bytes, so a server may tell
 * browsers to keep them for ever. All files except the apps are Brotli, so the server must send `Content-Encoding: br` for them.
 */

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, extname, join, matchesGlob, relative, resolve, sep } from "node:path";
import { parseArgs, promisify } from "node:util";
import { brotliCompress, constants } from "node:zlib";
import type { Part, Parts } from "../src/demo/host/download.ts";
import { memoryLimits } from "../src/demo/host/memory.ts";
import { digestOf } from "../src/demo/host/node/files.ts";

/** Files of the platform that the engine reads only when an app needs them, for the folder under the name `/image`. */
const LATER = [
  // Code and pictures that the usual app does not use.
  "/image/framework/*.dex.parts/*",
  "/image/framework/optional/*.dex",
  "/image/icu/tables/*.cnv",
  "/image/framework-res.apk.parts/**",
  "/image/rest/*.dex",
  "/image/fonts/Noto*.ttf",
];

const { values } = parseArgs({
  options: {
    program: { type: "string" },
    file: { type: "string", multiple: true, default: [] },
    start: { type: "string" },
    later: { type: "string", multiple: true, default: LATER },
    app: { type: "string", multiple: true, default: [] },
    out: { type: "string" },
    first: { type: "string" },
    soon: { type: "string" },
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

/** Node compresses several files at the same time when nobody waits for one of them. */
const compress = promisify(brotliCompress);

function brotli(bytes: Uint8Array): Promise<Uint8Array> {
  const { BROTLI_PARAM_QUALITY, BROTLI_PARAM_LGWIN, BROTLI_PARAM_SIZE_HINT, BROTLI_MAX_QUALITY } = constants;
  return compress(bytes, {
    params: {
      [BROTLI_PARAM_QUALITY]: values.quick ? QUICK : BROTLI_MAX_QUALITY,
      // Browsers read no larger window.
      [BROTLI_PARAM_LGWIN]: 24,
      [BROTLI_PARAM_SIZE_HINT]: bytes.length,
    },
  });
}

const hashOf = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex").slice(0, 12);

/** A name that no other bytes have. */
function ownName(name: string, bytes: Uint8Array): string {
  const end = extname(name);
  return `${basename(name, end).replace(/[^\w-]+/g, "-")}.${hashOf(bytes)}${end}`;
}

/** Writes a file, and gives what the list says about it. */
async function put(
  name: string,
  bytes: Uint8Array,
  isPacked: boolean,
  url = ownName(name, bytes),
): Promise<Pick<Part, "url" | "size" | "wire">> {
  const sent = isPacked ? await brotli(bytes) : bytes;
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

/** What stands beside the platform folder that is made from sources. */
const MADE = new Set(["platform", "licenses"]);

/** The platform folder among the files of the pack. */
function platformFolder(): string | undefined {
  const folders = values.file.map((pair) => resolve(pair.slice(pair.indexOf("=") + 1)));
  return folders.find((path) => existsSync(join(path, "image.json")));
}

/** The pages about the origin of the platform. They link to each other, so they keep their names, and their folder has the hash. */
async function papers(): Promise<Part[]> {
  const platform = platformFolder();
  const folder = platform ? join(dirname(realpathSync(platform)), "licenses") : "";
  if (!folder || !existsSync(folder)) return [];
  const all = filesOf(`licenses=${folder}`).map(([name, path]) => ({ name, bytes: readFileSync(path) }));
  const home = `licenses.${hashOf(Buffer.from(all.map(({ name, bytes }) => `${name} ${hashOf(bytes)}\n`).join("")))}`;
  mkdirSync(join(resolve(out as string), home), { recursive: true });
  return Promise.all(
    all.map(async ({ name, bytes }) => ({ name, ...(await put(name, bytes, false, `${home}/${basename(name)}`)) })),
  );
}

/**
 * Why this pack must stay on this computer, or nothing. Platform files of others may not be published, so a folder counts as open
 * only when the tool that makes it from sources has said so in it.
 */
function secret(): string | undefined {
  const folders = values.file.map((pair) => resolve(pair.slice(pair.indexOf("=") + 1)));
  const platform = platformFolder();
  if (!platform) return "it has no platform folder";
  const { sources, packages, parts } = JSON.parse(readFileSync(join(platform, "image.json"), "utf8")) as Record<
    string,
    unknown
  >;
  const isMade = Array.isArray(sources) && sources.length > 0 && !(Array.isArray(packages) && packages.length > 0);
  if (!isMade) return `${platform} is not made from open sources`;
  const known = new Set(["image.json", ...(Array.isArray(parts) ? parts : [])]);
  const added = readdirSync(platform).find((name) => !known.has(name));
  if (added) return `${platform} has "${added}", which is not in the list of its parts`;
  const root = dirname(realpathSync(platform));
  const other = readdirSync(root).find((name) => !MADE.has(name));
  if (other) return `${root} has files of another origin, such as ${other}`;
  const stranger = folders.find((path) => !realpathSync(path).startsWith(root + sep));
  if (stranger) return `${stranger} is not from the folder of the platform`;
  if (!existsSync(join(root, "licenses/platform.md"))) return `${root} has no page about its licenses`;
  const bare = values.app.find((pair) => !pair.includes(","));
  return bare ? `${bare} has no license beside it` : undefined;
}

/** What a visitor loads first, in the order in which the app needs it. */
const first = values.first ? (JSON.parse(readFileSync(values.first, "utf8")) as string[]) : undefined;
const soon = values.soon ? (JSON.parse(readFileSync(values.soon, "utf8")) as string[]) : [];
const isSoon = (name: string) => isLater(name) && soon.includes(name);
const isLater = (name: string) =>
  first ? !first.includes(name) : values.later.some((pattern) => matchesGlob(name, pattern));
/** Files that nobody has asked for go to the end. */
const turns = [...(first ?? []), ...soon];
const turnOf = (name: string) => (turns.includes(name) ? turns.indexOf(name) : Number.MAX_SAFE_INTEGER);
const bytes = readFileSync(program);
const made = mkdtempSync(join(tmpdir(), "bareapk-start-"));
const image = values.start ? startImage(values.start.replace(/\/$/, ""), made) : [];
const why = secret();
const list: Parts = {
  isOpen: why === undefined,
  program: {
    name: "program",
    ...(await put("bareapk.wasm", bytes, true)),
    memory: memoryLimits(bytes),
    digest: digestOf(bytes),
  },
  files: await Promise.all(
    [...values.file.flatMap(filesOf), ...image]
      .sort(([a], [b]) => turnOf(a) - turnOf(b))
      .map(async ([name, path]) => ({
        name,
        ...(await put(name, readFileSync(path), true)),
        ...(isLater(name) ? { later: true } : {}),
        ...(isSoon(name) ? { soon: true } : {}),
      })),
  ),
  apps: await Promise.all(
    values.app.map(async (pair) => {
      const [path = "", license] = pair.split(",");
      const text = license ? { license: (await put(`${basename(path)}.txt`, readFileSync(license), false)).url } : {};
      return { name: basename(path), ...(await put(path, readFileSync(path), false)), ...text };
    }),
  ),
  papers: await papers(),
};
rmSync(made, { recursive: true });
writeFileSync(values.list, `${JSON.stringify(list, null, 2)}\n`);

const megabytes = (parts: readonly Part[], what: "size" | "wire") =>
  (parts.reduce((sum, part) => sum + part[what], 0) / 1e6).toFixed(2);
const next = list.files.filter((part) => part.soon);
const later = list.files.filter((part) => part.later && !part.soon);
const visit = [list.program, ...list.files.filter((part) => !part.later)];
console.log(`program       ${megabytes([list.program], "size")} MB, ${megabytes([list.program], "wire")} MB packed`);
console.log(
  `first visit   ${megabytes(visit, "size")} MB, ${megabytes(visit, "wire")} MB packed, ${visit.length} files`,
);
console.log(`soon after    ${megabytes(next, "size")} MB, ${megabytes(next, "wire")} MB packed, ${next.length} files`);
console.log(
  `when asked    ${megabytes(later, "size")} MB, ${megabytes(later, "wire")} MB packed, ${later.length} files`,
);
console.log(why ? `only for tests: ${why}` : "may be published");
for (const app of list.apps) console.log(`${app.name} ${megabytes([app], "size")} MB as ${app.url}`);
