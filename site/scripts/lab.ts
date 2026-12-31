/**
 * The demo without its page: a server with the two headers that threads need, and a browser with an empty page that has the
 * engine and the machine below it on `window`. For tests of the engine and of apps in it.
 */

import { existsSync, readFileSync } from "node:fs";
import type { IncomingMessage, ServerResponse } from "node:http";
import { createRequire } from "node:module";
import { join } from "node:path";
import { type Browser, type BrowserType, chromium, firefox, type Page, webkit } from "playwright-core";
import type { Parts } from "../src/demo/host/download.ts";

export type Kind = "chromium" | "firefox" | "webkit";

export interface LabOptions {
  /** The folder that `demo-files.ts` has filled, with the list `parts.json` in it. */
  readonly folder: string;
  readonly kind?: Kind;
  /** A browser of this computer in place of the one of Playwright. */
  readonly program?: string | undefined;
  readonly size?: { width: number; height: number };
  /** Changes what the server says for a file, for example to be late. True when it has answered. */
  readonly answer?: (path: string, reply: ServerResponse) => boolean;
}

export interface Lab {
  readonly tab: Page;
  readonly browser: Browser;
  readonly parts: Parts;
  close(): Promise<void>;
}

const headers = {
  "Cross-Origin-Opener-Policy": "same-origin",
  "Cross-Origin-Embedder-Policy": "require-corp",
  "Cross-Origin-Resource-Policy": "same-origin",
  "Cache-Control": "no-store",
};

const page = `<!doctype html><html lang="en"><title>Lab</title><link rel="icon" href="data:,">
<style>body{margin:0;height:3000px}#phone{position:relative;width:360px;height:720px}
canvas{position:absolute;inset:0;width:100%;height:100%}#after{position:absolute;top:800px}</style>
<div id="phone"><canvas id="under"></canvas><canvas id="canvas" tabindex="0"></canvas></div><button id="after">After</button>
<script type="module">
import { engineFor } from "/host/index.ts";
import { Machine } from "/host/machine.ts";
Object.assign(window, { engineFor, Machine });
</script></html>`;

/** Astro has the server of the site, and it is no package of ours. */
async function serverOf(root: string, kind: Kind, middle: (request: IncomingMessage, reply: ServerResponse) => boolean) {
  const own = createRequire(import.meta.url);
  const astro = createRequire(own.resolve("astro/package.json"));
  const { createServer } = (await import(astro.resolve("vite"))) as typeof import("vite");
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

export async function openLab(options: LabOptions): Promise<Lab> {
  const { folder, kind = "chromium", size = { width: 400, height: 860 } } = options;
  const parts = JSON.parse(readFileSync(join(folder, "parts.json"), "utf8")) as Parts;
  const apps = new Set(parts.apps.map((app) => app.url));
  const send = (reply: ServerResponse, type: string, body: Uint8Array, more: Record<string, string> = {}) => {
    reply.writeHead(200, { ...headers, "Content-Type": type, "Content-Length": body.length, ...more });
    reply.end(body);
    return true;
  };
  const { server, url } = await serverOf(new URL("../src/demo", import.meta.url).pathname, kind, (request, reply) => {
    const path = request.url ?? "/";
    if (path === "/") return send(reply, "text/html", Buffer.from(page));
    if (!path.startsWith("/demo/")) return false;
    if (options.answer?.(path, reply)) return true;
    const name = decodeURIComponent(path.slice("/demo/".length));
    const file = join(folder, name);
    if (name.includes("..") || !existsSync(file)) {
      reply.writeHead(404, headers).end();
      return true;
    }
    const type = name.endsWith(".wasm") ? "application/wasm" : "application/octet-stream";
    return send(reply, type, readFileSync(file), apps.has(name) ? {} : { "Content-Encoding": "br" });
  });
  const players: Record<Kind, BrowserType> = { chromium, firefox, webkit };
  let browser: Browser | undefined;
  try {
    browser = await players[kind].launch({
      ...(options.program ? { executablePath: options.program } : {}),
      args: kind === "chromium" ? ["--password-store=basic", "--use-mock-keychain"] : [],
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
