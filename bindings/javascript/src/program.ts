import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { arch, platform } from "node:process";

const file = platform === "win32" ? "bareapk.exe" : "bareapk";

/** The program of the package for this computer (`@bareapk/darwin-arm64` and others). */
export function bundledProgram(): string | undefined {
  try {
    const program = createRequire(import.meta.url).resolve(`@bareapk/${platform}-${arch}/${file}`);
    return existsSync(program) ? program : undefined;
  } catch {
    // The package for this computer is optional, and not every computer has one.
    return undefined;
  }
}

/** The program of the package, else the one on the PATH. */
export const findProgram = (): string => bundledProgram() ?? file;

/** What to do on a computer without the program. */
export const ADVICE =
  `There is no program for ${platform}-${arch}. ` +
  "Get it with `pip install bareapk` or as a download from https://bareapk.com/docs/install";
