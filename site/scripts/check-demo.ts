/**
 * Checks the engine of the demo in a browser, with a program that speaks as an app and draws a square where the finger is:
 *
 *   node scripts/check-demo.ts FOLDER [chromium|firefox|webkit] [PROGRAM OF THE BROWSER]
 *
 * FOLDER is what `demo-files.ts` has made of that program, with one file for later and one for `--soon`. One line for each point, and the exit code 1 when one is wrong.
 */

import type { ServerResponse } from "node:http";
import type { End, Engine, Progress, Session } from "../src/demo/engine.ts";
import type { Parts } from "../src/demo/host/download.ts";
import { type Kind, openLab } from "./lab.ts";

interface Told {
  by: End["by"];
  kind?: string;
  detail?: string;
}
type Started = { ms: number; label: string; version: string } | { error: string; detail: string };
type Asked = Record<string, unknown>;

/** What the page of the lab has for this check. */
interface Tools {
  engineFor(parts: Parts, folder: URL): Engine;
  engine: Engine;
  session: Session & { ask(body: Asked): Promise<unknown> };
  control: AbortController;
  progress: Progress[];
  sizes: string[];
  asked: Asked[];
  ended: Told | undefined;
  go(apk: string): Promise<Started>;
  /** Hears what goes to the loudspeaker. */
  speaker: AnalyserNode | undefined;
  toneNow(): number;
  gapsIn(time: number): Promise<number>;
}
declare const window: Tools & Window;

const [folder, kind = "chromium", program] = process.argv.slice(2);
if (!folder) throw new Error("usage: node scripts/check-demo.ts FOLDER [chromium|firefox|webkit] [PROGRAM]");

const ground = "16,32,48";
const [amber, red, green, white, black] = ["255,192,64", "255,64,64", "64,255,64", "255,255,255", "0,0,0"];

/** Answers that wait until the test has seen its point. */
let isSlow = false;
const late: ServerResponse[] = [];
/** Files whose connection breaks the next time in the middle, with their size. */
const breaks = new Map<string, number>();
/** Scripts of workers that do not come the next time. */
const absent = new Set<string>();
/** What the browser has asked the server for. */
const requests: string[] = [];
const lab = await openLab({
  folder,
  kind: kind as Kind,
  program,
  answer(path, reply) {
    requests.push(path);
    if (path === "/demo/no.apk") {
      reply.writeHead(200, { "Cross-Origin-Resource-Policy": "same-origin", "Content-Length": 1 }).end("x");
      return true;
    }
    if (path === "/demo/silent.apk") {
      reply.writeHead(200, { "Cross-Origin-Resource-Policy": "same-origin", "Content-Length": 6 }).end("silent");
      return true;
    }
    if (path === "/demo/broken.apk") {
      reply.writeHead(200, { "Cross-Origin-Resource-Policy": "same-origin", "Content-Length": 1000 });
      reply.write("half of it");
      setTimeout(() => reply.destroy(), 50);
      return true;
    }
    const script = [...absent].find((name) => path.startsWith(`/host/${name}`));
    if (script) {
      absent.delete(script);
      reply.writeHead(503).end();
      return true;
    }
    const size = breaks.get(path);
    if (size !== undefined) {
      breaks.delete(path);
      reply.writeHead(200, { "Cross-Origin-Resource-Policy": "same-origin", "Content-Length": size });
      reply.write(new Uint8Array(size >> 1));
      setTimeout(() => reply.destroy(), 50);
      return true;
    }
    if (isSlow && path.endsWith(".wasm")) late.push(reply);
    return isSlow && path.endsWith(".wasm");
  },
});
const { tab, parts } = lab;
const app = parts.apps[0]?.url ?? "";
let wrong = 0;

function check(name: string, isRight: boolean, more: unknown = ""): void {
  if (!isRight) wrong++;
  console.log(`${isRight ? "ok   " : "WRONG"} ${name}${isRight || more === "" ? "" : `: ${JSON.stringify(more)}`}`);
}

tab.on("pageerror", (error) => check("no error in the page", false, error.message));
await tab.evaluate((list) => {
  const connect = AudioNode.prototype.connect as (this: AudioNode, to: AudioNode) => AudioNode;
  AudioNode.prototype.connect = function (this: AudioNode, to: AudioNode) {
    if (to instanceof AudioDestinationNode) {
      window.speaker = new AnalyserNode(this.context, { fftSize: 8192 });
      connect.call(this, window.speaker);
    }
    return connect.call(this, to);
  } as typeof AudioNode.prototype.connect;
  window.toneNow = () => {
    const { speaker } = window;
    if (!speaker) return 0;
    const levels = new Float32Array(speaker.frequencyBinCount);
    speaker.getFloatFrequencyData(levels);
    const loudest = levels.indexOf(Math.max(...levels));
    return loudest <= 0 ? 0 : (loudest * speaker.context.sampleRate) / speaker.fftSize;
  };
  // A tone never stays near zero for as long as a gap does.
  window.gapsIn = async (time) => {
    const samples = new Float32Array(8192);
    let gaps = 0;
    for (const end = performance.now() + time; performance.now() < end; ) {
      await new Promise((resolve) => setTimeout(resolve, 170));
      window.speaker?.getFloatTimeDomainData(samples);
      let quiet = 0;
      for (const sample of samples) {
        quiet = Math.abs(sample) < 0.001 ? quiet + 1 : 0;
        if (quiet === 32) gaps++;
      }
    }
    return gaps;
  };
  window.engine = window.engineFor(list, new URL("/demo/", location.href));
  window.asked = [];
  window.go = async (apk) => {
    window.progress = [];
    window.sizes = [];
    window.ended = undefined;
    window.control = new AbortController();
    const start = performance.now();
    try {
      const session = (await window.engine.start({
        canvas: document.getElementById("canvas") as HTMLCanvasElement,
        under: document.getElementById("under") as HTMLElement,
        apk: new URL(apk, new URL("/demo/", location.href)),
        dark: true,
        signal: window.control.signal,
        onProgress: (progress) => window.progress.push(progress),
        onSize: ({ width, height }) => window.sizes.push(`${width} x ${height}`),
      })) as Tools["session"];
      const ask = session.ask.bind(session);
      session.ask = (body) => {
        window.asked.push(body);
        return ask(body);
      };
      window.session = session;
      void session.ended.then((end) => {
        window.ended = end.by === "error" ? { by: "error", kind: end.error.kind, detail: end.error.detail } : end;
      });
      return { ms: Math.round(performance.now() - start), label: session.app.label, version: session.app.version };
    } catch (error) {
      const { kind, detail, name, message } = error as Error & { kind?: string; detail?: string };
      return { error: kind ?? name, detail: detail ?? message };
    }
  };
}, parts);

const go = (apk = app) => tab.evaluate((name) => window.go(name), apk);
const ended = async () => (await tab.waitForFunction(() => window.ended)).jsonValue();
const asked = async () => {
  await tab.waitForTimeout(150);
  return tab.evaluate(() => window.asked.splice(0));
};
const focused = () => tab.evaluate(() => document.activeElement?.id || document.activeElement?.localName);

async function colorAt(x: number, y: number): Promise<string> {
  const file = (await tab.screenshot()).toString("base64");
  return tab.evaluate(
    async ([data, left, top]) => {
      const picture = await createImageBitmap(await (await fetch(`data:image/png;base64,${data}`)).blob());
      const context = new OffscreenCanvas(1, 1).getContext("2d");
      context?.drawImage(picture, -left * devicePixelRatio, -top * devicePixelRatio);
      return [...(context?.getImageData(0, 0, 1, 1).data ?? [])].slice(0, 3).join();
    },
    [file, x, y] as const,
  );
}

/** A browser on a busy computer shows a picture some time after it has got it. */
async function shows(name: string, x: number, y: number, wanted: string): Promise<void> {
  let now = "";
  for (let i = 0; i < 20 && now !== wanted; i++) {
    now = await colorAt(x, y);
    if (now !== wanted) await tab.waitForTimeout(100);
  }
  check(name, now === wanted, now);
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

try {
  console.log(`${kind} ${lab.browser.version()}`);
  check("nothing is missing", same(await tab.evaluate(() => window.engine.missing()), []));

  let started = await go();
  check("an app starts", "ms" in started && started.label === "Check" && started.version === "1.2", started);
  const progress = await tab.evaluate(() => window.progress);
  const loads = progress.filter((step) => step.step === "download");
  const grows = loads.every((step, i) => i === 0 || step.loaded >= (loads[i - 1]?.loaded ?? 0));
  check("the total never changes", new Set(loads.map((step) => step.total)).size === 1, loads);
  // The first picture can come before the last file, and then nobody counts any more.
  check(
    "the count grows and stays below the total",
    grows && (loads.at(-1)?.loaded ?? 0) <= (loads[0]?.total ?? 0),
    loads,
  );
  check("the start ends with its last step", progress.at(-1)?.loaded === progress.at(-1)?.total, progress.at(-1));
  await shows("the first picture", 50, 50, amber);
  await shows("and what is beside it", 200, 400, ground);

  const soon = parts.files.find((part) => part.soon);
  const isHere = () => requests.filter((path) => path.endsWith(`/${soon?.url}`)).length === 1;
  for (let i = 0; i < 20 && !isHere(); i++) await tab.waitForTimeout(50);
  check("a file for soon has come by itself", isHere(), requests);
  const early = await tab.evaluate((name) => window.session.ask({ request: "read", name }), soon?.name);
  check("the program reads it", same((early as { Ok?: { size: number } }).Ok?.size, soon?.size) && isHere(), early);
  const later = parts.files.find((part) => part.later && !part.soon);
  const wasAsked = () => requests.some((path) => path.endsWith(`/${later?.url}`));
  check("a file for later was not loaded", later !== undefined && !wasAsked(), requests);
  const read = await tab.evaluate((name) => window.session.ask({ request: "read", name }), later?.name);
  const all = { Ok: { read: later?.size, reply: "done", size: later?.size, sum: 0 } };
  check("it comes when the program reads it", wasAsked() && same(read, all), read);

  await tab.evaluate(() => window.session.ask({ request: "beep" }));
  let tone = 0;
  for (let i = 0; i < 30 && Math.abs(tone - 440) > 15; i++) {
    await tab.waitForTimeout(100);
    tone = await tab.evaluate(() => window.toneNow());
  }
  if ((await tab.evaluate(() => window.speaker?.context.currentTime)) === 0) {
    console.log("skip  the sound: this browser finds no loudspeaker, so its clock stands still");
  } else {
    check("a tone of 440 Hz goes to the loudspeaker", Math.abs(tone - 440) <= 15, tone);
    const gaps = await tab.evaluate(() => window.gapsIn(1500));
    check("it has no gaps", gaps === 0, gaps);
  }
  await tab.evaluate(() => window.session.ask({ request: "quiet" }));
  await tab.waitForTimeout(500);
  check("the loudspeaker rests after it", await tab.evaluate(() => window.speaker?.context.state === "suspended"));

  await tab.mouse.move(180, 360);
  await tab.mouse.down();
  await shows("a finger is down there", 180, 360, red);
  await tab.mouse.move(240, 440, { steps: 5 });
  await tab.mouse.up();
  await shows("and goes up here", 240, 440, green);
  check("the canvas has the focus", (await focused()) === "canvas");
  await tab.mouse.wheel(0, 300);
  await tab.waitForTimeout(150);
  check("the wheel stays in the app", (await tab.evaluate(() => scrollY)) === 0);
  await tab.evaluate(() => {
    const phone = document.getElementById("phone");
    if (phone) phone.style.cssText = "transform:scale(.5);transform-origin:0 0";
  });
  await tab.mouse.click(90, 180);
  await shows("a tap on a phone that is shown smaller", 90, 180, green);
  await tab.evaluate(() => document.getElementById("phone")?.removeAttribute("style"));
  await tab.keyboard.press("Tab");
  check("Tab leaves the canvas", (await focused()) === "after");
  await tab.mouse.wheel(0, 100);
  await tab.waitForTimeout(150);
  check("then the wheel moves the page", (await tab.evaluate(() => scrollY)) > 0);
  await tab.evaluate(() => scrollTo(0, 0));

  await tab.evaluate(() => window.session.ask({ request: "turn" }));
  await shows("a wide picture keeps its shape", 180, 200, black);
  await shows("and lies in the middle", 340, 360, ground);
  const sizes = await tab.evaluate(() => window.sizes);
  check("the page hears each size", same(sizes, ["720 x 1440", "1440 x 720"]), sizes);
  await asked();
  await tab.mouse.click(180, 200);
  const beside = (await asked()).filter((body) => body.request === "pointer");
  check("a tap beside it is no tap", beside.length === 0, beside);
  await tab.mouse.click(180, 360);
  await shows("a tap on it", 180, 360, green);
  await tab.evaluate(() => window.session.ask({ request: "turn" }));

  await tab.mouse.click(60, 60);
  await tab.keyboard.press("e");
  await asked();
  check("a field of the app gets the focus", (await focused()) === "textarea");
  await tab.keyboard.type("Zo");
  await tab.keyboard.press("Backspace");
  await tab.keyboard.press("Enter");
  const down = (code: number) => ({ request: "keyboard", down: true, code, meta: 0, text: null });
  const typed = (await asked()).filter((body) => body.down !== false);
  const wanted = [{ request: "text", text: "Z" }, { request: "text", text: "o" }, down(67), down(66)];
  check("text and keys", same(typed, wanted), typed);
  if (kind === "chromium") {
    const tools = await tab.context().newCDPSession(tab);
    for (const text of ["に", "日本"]) {
      await tools.send("Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length });
    }
    await tools.send("Input.insertText", { text: "日本" });
    const composed = await asked();
    const steps = [
      { request: "compose", text: "に" },
      { request: "compose", text: "日本" },
      { request: "text", text: "日本" },
    ];
    check("an input method", same(composed, steps), composed);
  }
  await tab.keyboard.press("Tab");
  check("Tab leaves the field", (await focused()) === "after");
  const lost = (await asked()).filter((body) => body.request === "focus");
  check("the app hears that once", same(lost, [{ request: "focus", focused: false }]), lost);
  await tab.mouse.click(60, 60);
  await tab.evaluate(() => window.session.ask({ request: "clear_focus" }));
  await tab.waitForTimeout(150);
  check("without a field the canvas has the focus", (await focused()) === "canvas");

  await tab.evaluate(() => {
    const phone = document.getElementById("phone");
    if (phone) phone.style.height = "600px";
  });
  await shows("a new size", 50, 50, white);
  await tab.mouse.click(180, 360);
  await shows("a tap after it", 180, 360, green);
  await tab.evaluate(() => {
    window.session.pause(true);
    window.session.pause(false);
    window.session.back();
  });
  await tab.keyboard.press("q");
  check("the app ends itself", same(await ended(), { by: "app" }));
  await shows("its last picture stays", 180, 360, green);

  started = await go();
  check("a second start on the same canvas", "ms" in started, started);
  await tab.mouse.click(60, 60);
  await shows("it draws", 60, 60, green);
  await tab.keyboard.press("c");
  const crash = await ended();
  check("a crash of the app", same(crash, { by: "error", kind: "crash", detail: "Error" }), crash);
  await go();
  await tab.mouse.click(60, 60);
  await tab.keyboard.press("k");
  const killed = await ended();
  check("an app that kills itself", same(killed, { by: "error", kind: "crash", detail: "IOException" }), killed);
  await go();
  await tab.mouse.click(60, 60);
  await tab.keyboard.press("p");
  const panic = await ended();
  check("a panic", same(panic, { by: "error", kind: "crash", detail: "the key for a panic" }), panic);
  await go();
  await tab.evaluate(() => window.session.stop());
  check("a stop", same(await ended(), { by: "page" }));

  started = await go("no.apk");
  check("a file that is no APK", "error" in started && started.error === "apk", started);
  started = await go("missing.apk");
  check("a file that is not there", "error" in started && started.error === "network", started);
  started = await go("broken.apk");
  check("a connection that breaks", "error" in started && started.error === "network", started);
  // The seconds of the page go by faster, so that nobody waits half a minute here.
  await tab.evaluate(() => {
    const real = window.setInterval;
    window.setInterval = ((act: () => void) => {
      window.setInterval = real;
      return real(act, 40);
    }) as typeof window.setInterval;
  });
  started = await go("silent.apk");
  const isSilent = "error" in started && started.error === "crash" && started.detail === "no answer for 30 seconds";
  check("a program that says nothing", isSilent, started);
  for (const part of [parts.program, ...parts.files.filter((file) => !file.later), ...parts.apps]) {
    breaks.set(`/demo/${part.url}`, part.size);
  }
  started = await go();
  check("each connection breaks once, and the app starts", "ms" in started && breaks.size === 0, started);
  const again = (await tab.evaluate(() => window.progress)).filter((step) => step.step === "download");
  const falls = again.some((step, i) => step.loaded < (again[i - 1]?.loaded ?? 0));
  const most = Math.max(...again.map((step) => step.loaded));
  check("the count of bytes never falls", !falls && most <= (again[0]?.total ?? 0), again);
  await tab.evaluate(() => window.session.stop());
  isSlow = true;
  const stopped = go();
  await tab.waitForTimeout(500);
  await tab.evaluate(() => window.control.abort());
  started = await stopped;
  check("a stop during the download", "error" in started && started.error === "AbortError", started);
  isSlow = false;
  for (const reply of late) reply.destroy();
  started = await go();
  check("a start after that", "ms" in started, started);
  await tab.evaluate(async () => {
    await window.session.stop();
    // This one has not given itself to a worker yet.
    const canvas = document.getElementById("canvas");
    canvas?.replaceWith(canvas.cloneNode());
  });
  // In Safari the page draws the screen itself.
  const own = kind === "webkit" ? [] : ["screen-worker.ts"];
  for (const script of ["page-worker.ts", "gl/worker.ts", ...own]) absent.add(script);
  const next = await go();
  check("scripts of workers that do not come at first", "ms" in next && absent.size === 0, [next, ...absent]);
  await tab.mouse.click(180, 360);
  await shows("and the app draws", 180, 360, green);
  const limits = await tab.evaluate(async (apk) => {
    await window.session.stop();
    const { Memory } = WebAssembly;
    const asked: number[] = [];
    WebAssembly.Memory = class extends Memory {
      constructor(limit: WebAssembly.MemoryDescriptor) {
        asked.push(limit.maximum ?? 0);
        if (asked.length < 3) throw new RangeError("could not allocate memory");
        super(limit);
      }
    };
    const start = await window.go(apk);
    WebAssembly.Memory = Memory;
    return "ms" in start ? asked : start;
  }, app);
  const isLess =
    Array.isArray(limits) && limits.length === 3 && limits.every((limit, i) => limit < (limits[i - 1] ?? Infinity));
  check("a browser that refuses the first two sizes of memory", isLess, limits);
  console.log(`that start took ${"ms" in started ? started.ms : "?"} ms`);
} finally {
  await lab.close();
}
console.log(wrong === 0 ? "all points are right" : `${wrong} points are wrong`);
process.exit(wrong === 0 ? 0 : 1);
