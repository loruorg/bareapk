/**
 * What a visitor gets over the network from the server of the demo. A cache that has kept a file unpacked gives it so to everybody,
 * and then a first visit is three times as large. No page shows that, because browsers unpack without a word.
 */

import { request } from "node:https";
import type { Part, Parts } from "../src/demo/host/download.ts";

/** The cache keeps a copy for each page that asks, so the question has to look like the one of the real page. */
const PAGE = "https://bareapk.com";
/** Questions at the same time. */
const LANES = 16;

interface Sent {
  readonly status: number;
  readonly encoding: string;
  readonly bytes: number;
  /** What the cache says about itself, such as HIT. */
  readonly cache: string;
}

/** Asks as a browser does. `HEAD` tells the size without the file. */
function ask(url: URL, method: "GET" | "HEAD"): Promise<Sent> {
  const headers = { "Accept-Encoding": "gzip, deflate, br, zstd", Origin: PAGE };
  return new Promise((resolve, reject) => {
    const question = request(url, { method, headers }, (reply) => {
      let count = 0;
      reply.on("data", (piece: Buffer) => {
        count += piece.length;
      });
      reply.on("error", reject);
      reply.on("end", () => {
        const { "content-encoding": encoding = "none", "content-length": length } = reply.headers;
        const cache = String(reply.headers["cf-cache-status"] ?? "none");
        const bytes = method === "GET" ? count : Number(length ?? Number.NaN);
        resolve({ status: reply.statusCode ?? 0, encoding, bytes, cache });
      });
    });
    question.on("error", reject);
    question.end();
  });
}

/** Asks twice for each file of a list, for the copy from the storage and the one from the cache. Gives what is wrong. */
export async function faultsOf(parts: readonly Part[], from: URL, method: "GET" | "HEAD"): Promise<string[]> {
  const faults: string[] = [];
  const queue = [...parts];
  const lane = async () => {
    for (let part = queue.shift(); part; part = queue.shift()) {
      for (const time of ["first", "second"]) {
        const { status, encoding, bytes, cache } = await ask(new URL(part.url, from), method);
        if (status === 200 && encoding === "br" && bytes === part.wire) continue;
        faults.push(
          `${part.url}, ${time} time: ${status}, ${encoding}, ${bytes} bytes and not ${part.wire}, cache ${cache}`,
        );
      }
    }
  };
  await Promise.all(Array.from({ length: LANES }, lane));
  return faults;
}

/** The packed files that each visitor loads. */
export const visitOf = ({ program, files }: Parts): Part[] => [
  program,
  ...files.filter((part) => !part.later || part.soon),
];
