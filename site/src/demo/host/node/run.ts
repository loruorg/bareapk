/**
 * Runs the program without a page, for tests and for the start image:
 *
 *   node run.ts [--file NAME=PATH]... [--out FOLDER] [--picture FILE.rgba] [--send JSON]... [--env NAME=VALUE]...
 *     [--workers N] [--timing] PROGRAM.wasm [ARGUMENT]...
 *
 * `--file /image=folder` gives a whole folder, `--file /app.apk=some.apk` one file. What the program writes with `file_write`
 * goes to the folder of `--out`. `--send` puts a message into the queue of `take`, and what the program tells is printed as a
 * line. The last picture goes to the file of `--picture` as plain pixels, and its size is printed.
 */

import { mkdirSync, openSync, readdirSync, statSync, writeFileSync, writeSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { dirname, join, relative, resolve, sep } from "node:path";
import { parseArgs } from "node:util";
import { Worker } from "node:worker_threads";
import { Machine, type MachineFile } from "../machine.ts";
import { lastPicture } from "../screen.ts";
import type { FromThread } from "../shared.ts";

const { values, positionals } = parseArgs({
  allowPositionals: true,
  strict: true,
  options: {
    file: { type: "string", multiple: true, default: [] },
    out: { type: "string" },
    picture: { type: "string" },
    send: { type: "string", multiple: true, default: [] },
    env: { type: "string", multiple: true, default: [] },
    workers: { type: "string", default: "8" },
    timing: { type: "boolean", default: false },
  },
  // What follows the program belongs to it.
  args: ownArguments(process.argv.slice(2)),
});

/** The options of the program itself come after `--`. */
function ownArguments(all: string[]): string[] {
  const at = all.findIndex((text) => text.endsWith(".wasm"));
  return at < 0 ? all : [...all.slice(0, at), "--", ...all.slice(at)];
}

function pair(text: string): [string, string] {
  const at = text.indexOf("=");
  if (at < 1) throw new Error(`"${text}" needs the form NAME=VALUE`);
  return [text.slice(0, at), text.slice(at + 1)];
}

function filesOf(name: string, path: string): MachineFile[] {
  const one = (file: string, as: string): MachineFile => ({
    name: as,
    size: statSync(file).size,
    async load(into) {
      into.set(await readFile(file));
    },
  });
  if (!statSync(path).isDirectory()) return [one(path, name)];
  return readdirSync(path, { recursive: true, withFileTypes: true })
    .filter((entry) => !entry.isDirectory())
    .map((entry) => join(entry.parentPath, entry.name))
    .map((file) => one(file, `${name.replace(/\/$/, "")}/${relative(path, file).split(sep).join("/")}`));
}

const [path, ...rest] = positionals;
if (!path) throw new Error("usage: node run.ts [options] PROGRAM.wasm [ARGUMENT]...");
const start = performance.now();
const bytes = await readFile(path);
const module = await WebAssembly.compile(bytes);
const compiled = performance.now();
const outputs = new Map<string, number>();

function placeOf(name: string): number {
  const known = outputs.get(name);
  if (known !== undefined) return known;
  if (!values.out) throw new Error(`the program writes ${name}, and there is no --out`);
  const folder = resolve(values.out);
  const file = resolve(folder, `.${name.startsWith("/") ? "" : "/"}${name}`);
  if (!file.startsWith(folder + sep)) throw new Error(`the program writes outside of its folder: ${name}`);
  mkdirSync(dirname(file), { recursive: true });
  const opened = openSync(file, "w");
  outputs.set(name, opened);
  return opened;
}

const machine = new Machine(
  {
    program: { module, bytes },
    files: values.file.map(pair).flatMap(([name, from]) => filesOf(name, from)),
    args: [path, ...rest],
    environment: values.env,
    workers: Number(values.workers),
    takesFiles: true,
  },
  {
    hand(hear, fail) {
      const worker = new Worker(new URL("./worker.ts", import.meta.url));
      worker.on("message", (message: FromThread) => hear(message));
      worker.on("error", (error) => fail(String(error)));
      return { start: (kit) => worker.postMessage(kit), end: () => worker.terminate() };
    },
    tell: (text, payload) => console.log(payload.length > 0 ? `${text} + ${payload.length} bytes` : text),
    output: (stream, text) => writeSync(stream, text),
    write: (name, at, data) => writeSync(placeOf(name), data, 0, data.length, at),
  },
);
for (const text of values.send) machine.send(JSON.parse(text));

const end = await machine.ended;
if (values.timing) {
  const ms = (time: number) => `${Math.round(time)} ms`;
  const size = Math.round(machine.kit.memory.buffer.byteLength / 2 ** 20);
  console.error(
    `compile ${ms(compiled - start)}, run ${ms(performance.now() - compiled)}, ${machine.workers} workers, ${size} MB`,
  );
}
const picture = values.picture ? lastPicture(machine.kit) : undefined;
if (picture && values.picture) {
  writeFileSync(values.picture, picture.pixels);
  console.error(`picture ${picture.width} x ${picture.height}, number ${picture.count}`);
}
if (end.type === "crash") console.error(end.text);
process.exit(end.type === "exit" ? end.code : 134);
