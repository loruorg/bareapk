/**
 * The demo without its page: a server with the two headers that threads need, and a browser with an empty page that has the
 * engine and the machine below it on `window`. For tests of the engine and of apps in it.
 */

import { existsSync, readFileSync } from "node:fs";
import type { IncomingMessage, ServerResponse } from "node:http";
import { join } from "node:path";
import { type Browser, type BrowserType, chromium, firefox, type Page, webkit } from "playwright-core";
import { createServer } from "vite";
import type { Parts } from "../src/demo/host/download.ts";

export type Kind = "chromium" | "firefox" | "webkit";

export interface LabOptions {
  /** The folder that `demo-files.ts` has filled, with the list `parts.json` in it. */
  readonly folder: string;
  readonly kind?: Kind;
  /** A browser of this computer in place of the one of Playwright. */
  readonly program?: string | undefined;
  /** More words for the command line of Chromium, such as those for the graphics card. */
  readonly words?: readonly string[];
  readonly size?: { width: number; height: number };
  /** Changes what the server says for a file or a script, for example to be late. True when it has answered. */
  readonly answer?: (path: string, reply: ServerResponse, request: IncomingMessage) => boolean;
}

export interface Lab {
  readonly tab: Page;
  readonly browser: Browser;
  readonly parts: Parts;
  close(): Promise<void>;
}

export const headers = {
  "Cross-Origin-Opener-Policy": "same-origin",
  "Cross-Origin-Embedder-Policy": "require-corp",
  "Cross-Origin-Resource-Policy": "same-origin",
  "Cache-Control": "no-store",
};

const page = `<!doctype html><html lang="en"><title>Lab</title><link rel="icon" href="data:,">
<style>body{margin:0;height:3000px}#phone{position:relative;width:360px;height:720px}
#under,#canvas{position:absolute;inset:0;width:100%;height:100%}#under{overflow:hidden;background:#000}#after{position:absolute;top:800px}</style>
<div id="phone"><div id="under"></div><canvas id="canvas" tabindex="0"></canvas></div><button id="after">After</button>
<script type="module">
import { engineFor } from "/host/index.ts";
import { Machine } from "/host/machine.ts";
Object.assign(window, { engineFor, Machine });
</script></html>`;

async function serverOf(
  root: string,
  kind: Kind,
  middle: (request: IncomingMessage, reply: ServerResponse) => boolean,
) {
  const server = await createServer({
    configFile: false,
    root,
    cacheDir: join(root, `../../node_modules/.vite-lab-${kind}`),
    appType: "custom",
    logLevel: "warn",
    optimizeDeps: { noDiscovery: true },
    server: { host: "127.0.0.1", port: 0, hmr: false, headers },
    plugins: [
      {
        name: "lab",
        configureServer({ middlewares }) {
          middlewares.use((request, reply, next) => {
            if (!middle(request, reply)) next();
          });
        },
      },
    ],
  });
  await server.listen();
  const [url] = server.resolvedUrls?.local ?? [];
  if (!url) throw new Error("the server of the lab has no address");
  return { server, url };
}

/** The server alone, for a browser that somebody else opens. */
export async function serveLab({ folder, answer }: Pick<LabOptions, "folder" | "answer">, kind: Kind) {
  const parts = JSON.parse(readFileSync(join(folder, "parts.json"), "utf8")) as Parts;
  const plain = new Set([...parts.apps, ...parts.papers].map((part) => part.url));
  const send = (reply: ServerResponse, type: string, body: Uint8Array, more: Record<string, string> = {}) => {
    reply.writeHead(200, { ...headers, "Content-Type": type, "Content-Length": body.length, ...more });
    reply.end(body);
    return true;
  };
  const { server, url } = await serverOf(new URL("../src/demo", import.meta.url).pathname, kind, (request, reply) => {
    const path = request.url ?? "/";
    if (path === "/") return send(reply, "text/html", Buffer.from(page));
    if (answer?.(path, reply, request)) return true;
    if (!path.startsWith("/demo/")) return false;
    const name = decodeURIComponent(path.slice("/demo/".length));
    const file = join(folder, name);
    if (name.includes("..") || !existsSync(file)) {
      reply.writeHead(404, headers).end();
      return true;
    }
    const type = name.endsWith(".wasm") ? "application/wasm" : "application/octet-stream";
    return send(reply, type, readFileSync(file), plain.has(name) ? {} : { "Content-Encoding": "br" });
  });
  return { server, url, parts };
}

export async function openLab(options: LabOptions): Promise<Lab> {
  const { kind = "chromium", size = { width: 400, height: 860 } } = options;
  const { server, url, parts } = await serveLab(options, kind);
  const players: Record<Kind, BrowserType> = { chromium, firefox, webkit };
  let browser: Browser | undefined;
  try {
    browser = await players[kind].launch({
      ...(options.program ? { executablePath: options.program } : {}),
      args: kind === "chromium" ? ["--password-store=basic", "--use-mock-keychain", ...(options.words ?? [])] : [],
    });
    const tab = await browser.newPage({ viewport: size, deviceScaleFactor: 2 });
    await tab.goto(url);
    await tab.waitForFunction("window.engineFor");
    const started = browser;
    return {
      tab,
      browser,
      parts,
      async close() {
        await started.close();
        await server.close();
      },
    };
  } catch (error) {
    await browser?.close();
    await server.close();
    throw error;
  }
}
