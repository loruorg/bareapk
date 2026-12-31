#!/usr/bin/env node
/**
 * The program for browsers in the place of `bareapk session`, so that everything that controls an app controls this one too:
 *
 *   bareapk --session-program session.ts --image FOLDER ...
 *
 * The platform folder has the program as `bareapk.wasm`, because a start image fits only the program that made it. The app keeps
 * its data in the memory of the program, and they are gone at its end.
 */

import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { Machine } from "../machine.ts";
import { filesOf } from "./files.ts";
import { framesOf, toBytes } from "./frames.ts";
import { hand } from "./hand.ts";

const PROGRAM = "bareapk.wasm";
const IMAGE = "/image";

/** What this file reads of the first message. The program gets all the rest as it is. */
interface Start {
  readonly type: "start";
  readonly options: { readonly image: string; readonly apks: readonly string[] };
}

function isStart(message: unknown): message is Start {
  if (typeof message !== "object" || message === null || !("type" in message) || message.type !== "start") return false;
  if (!("options" in message) || typeof message.options !== "object" || message.options === null) return false;
  const { options } = message;
  return "image" in options && typeof options.image === "string" && "apks" in options && Array.isArray(options.apks);
}

async function begin({ options }: Start): Promise<Machine> {
  const bytes = await readFile(join(options.image, PROGRAM));
  const apks = options.apks.map((path, i) => ({ path, name: `/app/${i}.apk` }));
  const machine = new Machine(
    {
      program: { module: await WebAssembly.compile(bytes), bytes },
      files: [
        ...filesOf(IMAGE, options.image).filter(({ name }) => name !== `${IMAGE}/${PROGRAM}`),
        ...apks.flatMap(({ path, name }) => filesOf(name, path)),
      ],
      args: ["bareapk", "session"],
    },
    {
      hand,
      tell: (text, payload) => process.stdout.write(toBytes({ text, payload })),
      // The controller reads messages from the other stream.
      output: (_, text) => process.stderr.write(text),
    },
  );
  const inside = {
    image: IMAGE,
    apks: apks.map(({ name }) => name),
    profile: "/profile",
    made_files: null,
    shared_folder: null,
  };
  machine.send({ type: "start", options: { ...options, ...inside }, frames: null });
  return machine;
}

const frames = framesOf(process.stdin);
const first = await frames.next();
const start: unknown = first.done ? undefined : JSON.parse(first.value.text);
if (!isStart(start)) throw new Error("the first message must say what to start");
const machine = await begin(start);

// A controller that is gone needs no answers.
process.stdout.on("error", () => machine.stop());
void machine.ended.then((end) => {
  if (end.type === "crash") process.stderr.write(`${end.text}\n`);
  const code = end.type === "exit" ? end.code : end.type === "stopped" ? 0 : 134;
  // The last messages are still on their way through the pipes.
  process.stdout.end(() => process.stderr.end(() => process.exit(code)));
});
for await (const { text } of frames) machine.send(JSON.parse(text));
machine.stop();
