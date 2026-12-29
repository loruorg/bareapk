import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import { arch, platform } from "node:process";

/** The program of the package for this computer (`@bareapk/darwin-arm64` and others), else the one on the PATH. */
export function findProgram(): string {
  const file = platform === "win32" ? "bareapk.exe" : "bareapk";
  try {
    const bundled = createRequire(import.meta.url).resolve(`@bareapk/${platform}-${arch}/${file}`);
    if (existsSync(bundled)) return bundled;
  } catch {
    // The package for this computer is optional.
  }
  return file;
}
