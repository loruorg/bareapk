/**
 * Sends the files of the demo to the bucket behind demo.bareapk.com, except those that are there:
 *
 *   node scripts/demo-upload.ts FOLDER
 *
 * FOLDER is what `demo-files.ts` has made, from open sources only. It needs `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID`. The rules of the zone
 * allow pages of other addresses to read the files, and keep them in the caches of Cloudflare.
 */

import { readFileSync } from "node:fs";
import { extname, join } from "node:path";
import type { Parts } from "../src/demo/host/download.ts";
import { faultsOf, visitOf } from "./wire.ts";

const BUCKET = "bareapk-demo";
/** Uploads at the same time. */
const LANES = 6;

const types: Readonly<Record<string, string>> = {
  ".wasm": "application/wasm",
  ".apk": "application/vnd.android.package-archive",
  ".txt": "text/plain; charset=utf-8",
  ".md": "text/markdown; charset=utf-8",
  ".gz": "application/gzip",
};

const [folder] = process.argv.slice(2);
const { CLOUDFLARE_API_TOKEN: token, CLOUDFLARE_ACCOUNT_ID: account } = process.env;
if (!folder || !token || !account)
  throw new Error("usage: demo-upload.ts FOLDER, with the two variables of Cloudflare");
const parts = JSON.parse(readFileSync(join(folder, "parts.json"), "utf8")) as Parts;

// An older list says nothing about it, and then the answer is no.
if (parts.isOpen !== true) {
  throw new Error("this pack is only for tests. A public one needs the platform of `cargo xtask web-platform`");
}

const packed = [parts.program, ...parts.files].map((part) => ({ name: part.url, isPacked: true }));
const plain = [
  ...parts.apps.flatMap((app) => [app.url, ...(app.license ? [app.license] : [])]),
  ...parts.papers.map((paper) => paper.url),
];
const queue = [...packed, ...plain.map((name) => ({ name, isPacked: false }))];

const objects = `https://api.cloudflare.com/client/v4/accounts/${account}/r2/buckets/${BUCKET}/objects`;

/** Names of all files in the bucket. A question to the public address would leave a "not found" in its caches. */
async function present(): Promise<Set<string>> {
  const names = new Set<string>();
  let cursor: string | undefined;
  do {
    const query = new URLSearchParams({ per_page: "1000", ...(cursor ? { cursor } : {}) });
    const answer = await fetch(`${objects}?${query}`, { headers: { Authorization: `Bearer ${token}` } });
    if (!answer.ok) throw new Error(`the bucket gives no list: ${answer.status}`);
    const page = (await answer.json()) as { result: { key: string }[]; result_info?: { cursor?: string } };
    for (const { key } of page.result) names.add(key);
    cursor = page.result_info?.cursor;
  } while (cursor);
  return names;
}

async function send(name: string, isPacked: boolean): Promise<void> {
  const answer = await fetch(`${objects}/${encodeURIComponent(name)}`, {
    method: "PUT",
    headers: {
      Authorization: `Bearer ${token}`,
      "Content-Type": types[extname(name)] ?? "application/octet-stream",
      "Cache-Control": "public, max-age=31536000, immutable",
      ...(isPacked ? { "Content-Encoding": "br" } : {}),
    },
    body: readFileSync(join(folder as string, name)),
  });
  if (!answer.ok) throw new Error(`${name}: the bucket says ${answer.status}: ${(await answer.text()).slice(0, 300)}`);
}

// The name has a hash of the bytes, so a file that is there is the right one.
const there = await present();
const missing = queue.filter(({ name }) => !there.has(name));
const count = missing.length;
await Promise.all(
  Array.from({ length: LANES }, async () => {
    for (let next = missing.shift(); next; next = missing.shift()) await send(next.name, next.isPacked);
  }),
);
console.log(`${count} files sent, ${queue.length - count} were there`);

// The first question of a region decides what the cache keeps, so this one comes before any visitor.
const server = new URL("https://demo.bareapk.com/");
const faults = [
  ...(await faultsOf([parts.program, ...parts.files], server, "HEAD")),
  ...(await faultsOf(visitOf(parts), server, "GET")),
];
for (const fault of faults) console.error(fault);
if (faults.length > 0) throw new Error(`the server sends ${faults.length} files in another way than they were packed`);
console.log(`all ${packed.length} packed files come as they were packed, twice`);
