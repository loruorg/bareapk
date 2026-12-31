/** Files of the computer for a program that runs in Node. */

import { createHash } from "node:crypto";
import { readdirSync, statSync, writeSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join, relative, sep } from "node:path";
import type { MachineFile } from "../machine.ts";

/** Names exactly this program, for its start image. */
export function digestOf(program: Uint8Array): string {
  return createHash("sha256").update(program).digest("hex").slice(0, 16);
}

/** Writes all bytes. A pipe takes only as much as it has room for, and says so. */
export function writeAll(file: number, bytes: Uint8Array, at: number | null = null): void {
  const still = new Int32Array(new SharedArrayBuffer(4));
  for (let done = 0; done < bytes.length; ) {
    try {
      done += writeSync(file, bytes, done, bytes.length - done, at === null ? null : at + done);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EAGAIN") throw error;
      Atomics.wait(still, 0, 0, 1);
    }
  }
}

/** The file at `path` under the name `name`, or all files of a folder below that name. */
export function filesOf(name: string, path: string): MachineFile[] {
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
