/**
 * Runs the scenes of `bareapk-gl` in a browser, where WebGL draws what the program asks of OpenGL ES:
 *
 *   cargo test -p bareapk-gl --no-default-features --target wasm32-wasip1-threads --test es2 --test es3 --no-run
 *   node scripts/check-gl.ts [--card] [chromium|firefox|webkit] FILE.wasm ... [SCENE ...]
 *
 * `--card` asks Chromium for the graphics card. Names of scenes choose which ones run. One line for each scene, and the exit code 1 when one is wrong.
 */

import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import type { openGl } from "../src/demo/host/gl/page.ts";
import type { Hand, Machine, MachineEnd } from "../src/demo/host/machine.ts";
import type { FromThread, Kit } from "../src/demo/host/shared.ts";
import { type Kind, openLab } from "./lab.ts";

interface Ran {
  text: string;
  end: MachineEnd;
  failure: string | undefined;
}

declare const window: { Machine: typeof Machine; run(url: string, args: string[]): Promise<Ran> } & Window;

const words = process.argv.slice(2);
const isKind = (word: string): word is Kind => ["chromium", "firefox", "webkit"].includes(word);
const kind = words.find(isKind) ?? "chromium";
const files = words.filter((word) => word.endsWith(".wasm"));
const scenes = words.filter((word) => !isKind(word) && !word.startsWith("--") && !files.includes(word));
const card = ["--ignore-gpu-blocklist", "--use-angle=vulkan", "--enable-features=Vulkan"];
if (files.length === 0)
  throw new Error("usage: node scripts/check-gl.ts [--card] [chromium|firefox|webkit] FILE.wasm ... [SCENE ...]");

const folder = mkdtempSync(join(tmpdir(), "bareapk-gl-"));
writeFileSync(join(folder, "parts.json"), JSON.stringify({ files: [], apps: [], papers: [] }));
const lab = await openLab({
  folder,
  kind,
  words: words.includes("--card") ? card : ["--enable-unsafe-swiftshader"],
  answer(path, reply) {
    const file = files.find((one) => path === `/demo/${basename(one)}`);
    if (!file) return false;
    reply.writeHead(200, { "Content-Type": "application/wasm", "Cross-Origin-Resource-Policy": "same-origin" });
    reply.end(readFileSync(file));
    return true;
  },
});
const { tab } = lab;
tab.on("pageerror", (error) => console.log(`error in the page: ${error.message}`));
tab.on("console", (message) => console.log(`the page says: ${message.text()}`));
let wrong = 0;

try {
  await tab.evaluate(async () => {
    const own = "/host/gl/page.ts";
    const page = (await import(/* @vite-ignore */ own)) as { openGl: typeof openGl };
    const programs = new Map<string, { module: WebAssembly.Module; bytes: Uint8Array }>();
    window.run = async (url, args) => {
      let program = programs.get(url);
      if (!program) {
        const bytes = new Uint8Array(await (await fetch(url)).arrayBuffer());
        program = { bytes, module: await WebAssembly.compile(bytes) };
        programs.set(url, program);
      }
      let [text, failure]: [string, string | undefined] = ["", undefined];
      let surfaces: ReturnType<typeof openGl> | undefined;
      const machine = new window.Machine(
        { program, files: [], digest: url, args: ["test", ...args], workers: 4, hasGl: true },
        {
          hand(hear, fail): Hand {
            const worker = new Worker("/host/page-worker.ts", { type: "module" });
            worker.onmessage = ({ data }: MessageEvent<FromThread>) => hear(data);
            worker.onerror = (event) => fail(event.message || "the script of the worker did not load");
            return { start: (kit: Kit) => worker.postMessage(kit), end: () => worker.terminate() };
          },
          tell() {},
          output(_, bytes) {
            text += new TextDecoder().decode(bytes);
          },
          gl(message) {
            if (message.type !== "missing" && message.type !== "lacks") surfaces?.hear(message);
          },
        },
      );
      const under = document.getElementById("under") as HTMLElement;
      surfaces = page.openGl(under, machine.kit.memory, {
        fail(why) {
          const texts = { missing: "this browser has no WebGL 2 in a worker", unseen: "no picture came" };
          failure = why.type === "failed" ? why.text : texts[why.type];
          machine.stop();
        },
        seen() {},
        redraw() {},
      });
      const end = await machine.ended;
      surfaces.stop();
      return { text, end, failure };
    };
  });
  for (const file of files) {
    const url = `/demo/${basename(file)}`;
    const run = (args: string[]) => tab.evaluate(([name, list]) => window.run(name, list), [url, args] as const);
    const { text: list } = await run(["--list"]);
    const names = [...list.matchAll(/^(\S+): test$/gm)].map(([, name = ""]) => name);
    if (names.length === 0) throw new Error(`${file} has no scenes: ${list}`);
    for (const name of names.filter((one) => scenes.length === 0 || scenes.includes(one))) {
      const { text, end, failure } = await run([name, "--exact", "--nocapture", "--test-threads=1"]);
      const isRight = !failure && end.type === "exit" && end.code === 0;
      if (!isRight) wrong++;
      const why = failure ?? (end.type === "crash" ? end.text.split("\n")[0] : end.type);
      console.log(`${isRight ? "ok   " : "WRONG"} ${name}${isRight ? "" : `: ${why}\n${text.trim()}`}`);
    }
  }
} finally {
  await lab.close();
  rmSync(folder, { recursive: true });
}
console.log(wrong === 0 ? "all scenes are right" : `${wrong} scenes are wrong`);
process.exit(wrong === 0 ? 0 : 1);
