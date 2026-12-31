#!/usr/bin/env node
import { spawn } from "node:child_process";
import { findProgram } from "./program.js";

const child = spawn(findProgram(), process.argv.slice(2), { stdio: "inherit" });
child.on("error", (error) => {
  console.error(`error: cannot start bareapk: ${error.message}. Install it from https://bareapk.com/docs`);
  process.exitCode = 1;
});
// The program decides what a signal means. It must not go on alone when this process gets one.
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) process.on(signal, () => child.kill(signal));
child.on("exit", (code) => {
  process.exitCode = code ?? 1;
});
