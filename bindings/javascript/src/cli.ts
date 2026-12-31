#!/usr/bin/env node
import { spawn } from "node:child_process";
import { ADVICE, bundledProgram } from "./program.js";

// This command has the same name as the program, so it must not look for it on the PATH and find itself.
const program = bundledProgram();
if (program) run(program);
else {
  console.error(`error: ${ADVICE}`);
  process.exitCode = 1;
}

function run(program: string): void {
  const child = spawn(program, process.argv.slice(2), { stdio: "inherit" });
  child.on("error", (error) => {
    console.error(`error: cannot start bareapk: ${error.message}. See https://bareapk.com/docs`);
    process.exitCode = 1;
  });
  // The program decides what a signal means. It must not go on alone when this process gets one.
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) process.on(signal, () => child.kill(signal));
  child.on("exit", (code) => {
    process.exitCode = code ?? 1;
  });
}
