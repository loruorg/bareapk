/** Files of the computer for a program that runs in Node. */

import { createHash } from "node:crypto";
import { readdirSync, statSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { join, relative, sep } from "node:path";
import type { MachineFile } from "../machine.ts";

/** Names exactly this program, for its start image. */
export function digestOf(program: Uint8Array): string {
  return createHash("sha256").update(program).digest("hex").slice(0, 16);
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
