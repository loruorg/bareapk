/** What a visitor hears about a start that failed or an app that stopped. */

import { EngineError, type ErrorKind } from "../engine.ts";

export interface Failure {
  readonly kind: string;
  readonly message: string;
  readonly abi?: string;
}

/** Parts of Android that are not in the demo, by what the stack trace of an app without them has in it. */
const absent: readonly (readonly [RegExp, string])[] = [[/android\.webkit\.WebViewFactory/, "web pages"]];

/** The program did not take the app. */
export function errorOf(failure: Failure): EngineError {
  const kinds: Record<string, ErrorKind> = { missing_abi: "needs", unsupported: "needs", invalid_request: "apk" };
  const kind = kinds[failure.kind] ?? "crash";
  return new EngineError(kind, failure.abi ? `machine code for ${failure.abi}` : failure.message);
}

/** The app stopped with an exception that nobody caught. `trace` is empty when it said nothing about the cause. */
export function crashOf(trace: string): EngineError {
  const [, part] = absent.find(([pattern]) => pattern.test(trace)) ?? [];
  if (part) return new EngineError("needs", part);
  const cause = trace.split("\n").find((line) => line !== "" && !/^(FATAL EXCEPTION|Process): /.test(line));
  return new EngineError("crash", cause ?? "the app stopped");
}
