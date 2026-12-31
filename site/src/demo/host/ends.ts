/** What a visitor hears about a start that failed or an app that stopped. */

import { EngineError, type ErrorKind } from "../engine.ts";

export interface Failure {
  readonly kind: string;
  readonly message: string;
  readonly abi?: string;
}

const ALL_PARTS =
  "one part of an app that comes in several files. Open the .apks, .xapk or .apkm file that has all of them";
/** For a file without code. Parts for a language or a screen have none. */
export const NO_CODE = `it has no code, so it is perhaps ${ALL_PARTS}`;

/** Causes that a visitor can understand, by what the stack trace of an app has in it. */
const causes: readonly (readonly [RegExp, ErrorKind, string])[] = [
  [/android\.webkit\.WebViewFactory/, "needs", "web pages"],
  // Some apps catch the error of the system and throw one of their own.
  [/UnsatisfiedLinkError|couldn't find DSO|No implementation found for/, "needs", "native code"],
  [/Unable to instantiate (activity|application)[\s\S]*ClassNotFoundException/, "apk", "a part of its code is missing"],
];

/** What browsers and the program say when there is no more memory. A wrong address also has the word in its text. */
const NO_ROOM = /out of memory|allocat|enough memory/i;

/** The engine itself stopped, for this reason. */
export function stopped(reason: string): EngineError {
  return new EngineError(NO_ROOM.test(reason) ? "memory" : "crash", reason);
}

/** Reasons of the program for an app that it does not install, by the words that it uses. */
const refusals: readonly (readonly [RegExp, ErrorKind, string])[] = [
  [/API level/, "needs", "a newer Android"],
  [/has (machine )?code for/, "needs", "native code"],
  [/split into several APKs|only splits/, "apk", `it is ${ALL_PARTS}`],
];

/** The program did not take the app. */
export function errorOf(failure: Failure): EngineError {
  if (failure.kind === "missing_abi" || failure.abi) return new EngineError("needs", "native code");
  if (failure.kind !== "invalid_request" && failure.kind !== "unsupported") return stopped(failure.message);
  console.warn(failure.message);
  const [, kind, text] = refusals.find(([pattern]) => pattern.test(failure.message)) ?? [];
  if (kind && text) return new EngineError(kind, text);
  if (failure.kind === "unsupported") return new EngineError("needs", failure.message);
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
  const [, cause] = [...trace.matchAll(/^Caused by: ([\w.$]+)/gm)].at(-1) ?? [];
  const first = trace.split("\n").find((line) => line !== "" && !/^(FATAL EXCEPTION|Process): /.test(line));
  return (cause ?? /^[\w.$]+/.exec(first ?? "")?.[0])?.split(/[.$]/).at(-1);
}
