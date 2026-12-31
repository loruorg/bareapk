import assert from "node:assert/strict";
import { test } from "node:test";
import { type Frame, framesOf, startOf, toBytes } from "./frames.ts";

const FRAMES: Frame[] = [
  { text: '{"type":"ready"}', payload: new Uint8Array() },
  { text: '{"label":"Zoë ✓"}', payload: new Uint8Array([1, 2, 3]) },
  { text: "", payload: new Uint8Array(70_000).fill(7) },
];

async function* cut(bytes: Uint8Array, size: number): AsyncGenerator<Uint8Array> {
  for (let at = 0; at < bytes.length; at += size) yield bytes.subarray(at, at + size);
}

async function read(bytes: Uint8Array, size: number): Promise<Frame[]> {
  const out: Frame[] = [];
  for await (const frame of framesOf(cut(bytes, size))) out.push({ ...frame, payload: new Uint8Array(frame.payload) });
  return out;
}

const all = new Uint8Array(Buffer.concat(FRAMES.map(toBytes)));

for (const size of [1, 7, 8, 9, 4096, all.length]) {
  test(`messages survive a stream in pieces of ${size} bytes`, async () => {
    assert.deepEqual(await read(all, size), FRAMES);
  });
}

test("a stream that ends in a message is an error", async () => {
  for (const length of [1, 8, 12, all.length - 1]) await assert.rejects(read(all.subarray(0, length), 5), /middle/);
});

test("a length without sense is an error", async () => {
  await assert.rejects(read(new Uint8Array(16).fill(255), 16), /too long/);
});

test("the first message names the files", () => {
  const first = (text: string) => startOf({ text, payload: new Uint8Array() });
  const { options } = first('{"type":"start","options":{"image":"/image","apks":["/one.apk"],"locale":"en-US"}}');
  assert.deepEqual(options, { image: "/image", apks: ["/one.apk"], locale: "en-US" });
  for (const text of ["null", '{"type":"ask"}', '{"type":"start"}', '{"type":"start","options":{"image":"/image"}}']) {
    assert.throws(() => first(text), /must say what to start/);
  }
  assert.throws(() => startOf(undefined), /must say what to start/);
});
