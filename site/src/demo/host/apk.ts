/** Looks at the file of a visitor before anything else is loaded, so that a wrong one gets its answer at once. */

import { EngineError } from "../engine.ts";

/** The end record of a ZIP archive: 22 bytes, and a comment of up to 65535 behind them. */
const RECORD = 22;
const COMMENT = 0xffff;
const END = 0x06054b50;
const ENTRY = 0x02014b50;
const FILE = 0x04034b50;
/** An archive with the longer form of ZIP says this in place of a number. */
const LONG = 0xffffffff;
/** What the engine in the browser would run of an app with native code. */
const ABI = "arm64-v8a";

const viewOf = async (part: Blob) => new DataView(await part.arrayBuffer());

/** The names of all files in the archive, or nothing when only the engine can read it. */
async function namesIn(file: Blob): Promise<string[] | undefined> {
  const tail = await viewOf(file.slice(Math.max(file.size - RECORD - COMMENT, 0)));
  let end = tail.byteLength - RECORD;
  while (end >= 0 && tail.getUint32(end, true) !== END) end--;
  if (end < 0) {
    const head = await viewOf(file.slice(0, 4));
    const isBegun = head.byteLength === 4 && head.getUint32(0, true) === FILE;
    throw new EngineError("apk", isBegun ? "the end of the file is missing" : "it is not an APK");
  }
  const size = tail.getUint32(end + 12, true);
  const start = tail.getUint32(end + 16, true);
  if (size === LONG || start === LONG) return undefined;
  const list = await viewOf(file.slice(start, start + size));
  const names: string[] = [];
  const text = new TextDecoder();
  for (let at = 0; at + 46 <= list.byteLength && list.getUint32(at, true) === ENTRY; ) {
    const length = list.getUint16(at + 28, true);
    if (at + 46 + length > list.byteLength) break;
    names.push(text.decode(new Uint8Array(list.buffer, at + 46, length)));
    at += 46 + length + list.getUint16(at + 30, true) + list.getUint16(at + 32, true);
  }
  if (names.length === 0) throw new EngineError("apk", "the file is damaged");
  return names;
}

/** Fails with what is wrong with the file. Whatever this does not see, the engine finds. */
export async function checkApk(file: Blob): Promise<void> {
  const names = await namesIn(file);
  if (!names) return;
  if (!names.includes("AndroidManifest.xml")) {
    // An archive with all parts of an app is good.
    if (names.some((name) => name.endsWith(".apk"))) return;
    throw new EngineError("apk", "there is no app in it");
  }
  if (!names.some((name) => /^classes\d*\.dex$/.test(name))) {
    throw new EngineError("apk", "it has no code, so it is perhaps one part of an app that comes in several files");
  }
  const abis = new Set(names.flatMap((name) => /^lib\/([^/]+)\/[^/]+\.so$/.exec(name)?.[1] ?? []));
  if (abis.size > 0 && !abis.has(ABI)) throw new EngineError("needs", "native code");
}
