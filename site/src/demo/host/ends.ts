/** What a visitor hears about a start that failed or an app that stopped. */

import { EngineError, type ErrorKind } from "../engine.ts";

export interface Failure {
  readonly kind: string;
  readonly message: string;
  readonly abi?: string;
}

/** Causes that a visitor can understand, by what the stack trace of an app has in it. */
const causes: readonly (readonly [RegExp, ErrorKind, string])[] = [
  [/android\.webkit\.WebViewFactory/, "needs", "web pages"],
  [/UnsatisfiedLinkError/, "needs", "native code"],
  [/Unable to instantiate (activity|application)[\s\S]*ClassNotFoundException/, "apk", "a part of its code is missing"],
];

/** The program did not take the app. */
export function errorOf(failure: Failure): EngineError {
  if (failure.kind === "missing_abi" || failure.abi) return new EngineError("needs", "native code");
  if (failure.kind === "unsupported") return new EngineError("needs", failure.message);
  if (failure.kind !== "invalid_request") return new EngineError("crash", failure.message);
  console.warn(failure.message);
  if (/API level/.test(failure.message)) return new EngineError("needs", "a newer Android");
  return new EngineError("apk", "the file is damaged");
}

/** The app stopped with an exception that nobody caught. `trace` is empty when it said nothing about the cause. */
export function crashOf(trace: string): EngineError {
  // The makers of an app who try it here find the whole text in the tools of the browser.
  if (trace) console.warn(trace);
  const [, kind, text] = causes.find(([pattern]) => pattern.test(trace)) ?? [];
  if (kind && text) return new EngineError(kind, text);
  return new EngineError("crash", nameOf(trace) ?? "it gave no reason");
}

/** The name of the exception that was the first cause, without its package and its text. */
function nameOf(trace: string): string | undefined {
  const inner = [...trace.matchAll(/^Caused by: ([\w.$]+)/gm)].at(-1);
  const outer = [
    ...(trace.split("\n").find(isCause) ?? "").matchAll(/((?:\w+\.)+[A-Z][\w$]*(?:Exception|Error))\b/g),
  ].at(-1);
  return (inner ?? outer)?.[1]?.split(/[.$]/).at(-1);
}

const isCause = (line: string) => line !== "" && !/^(FATAL EXCEPTION|Process): /.test(line);
