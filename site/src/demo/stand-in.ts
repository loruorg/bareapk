import { type End, type Engine, EngineError, type ErrorKind, type Missing } from "./engine";

/**
 * Pretends to be the engine, for work on the page. The address chooses what happens:
 * `?demo=network`, `memory`, `apk`, `needs`, `crash`, `later-crash`, `closes`, `missing`, `slow`, `cached`, `wide`.
 */
const wish = new URLSearchParams(location.search).get("demo") ?? "";

const wait = (ms: number, signal: AbortSignal) =>
  new Promise<void>((done, fail) => {
    signal.throwIfAborted();
    const timer = setTimeout(done, ms);
    signal.addEventListener("abort", () => {
      clearTimeout(timer);
      fail(signal.reason);
    });
  });

export const standIn: Engine = {
  size: 12_400_000,
  missing: (): Missing[] => (wish === "missing" ? ["threads", "isolation"] : []),
  async start({ canvas, apk, onProgress, onSize, signal }) {
    const total = 12_700_000;
    const fail = (kind: ErrorKind, detail: string) => {
      if (wish === kind) throw new EngineError(kind, detail);
    };
    if (apk instanceof File && !apk.name.endsWith(".apk")) throw new EngineError("apk", "no ZIP archive");
    for (let loaded = 0; loaded < total; ) {
      loaded =
        wish === "cached" ? total : Math.min(total, loaded + Math.random() * (wish === "slow" ? 120_000 : 420_000));
      onProgress({ step: "download", loaded, total });
      await wait(80, signal);
      if (loaded > total * 0.4) fail("network", "demo.bareapk.com");
    }
    for (let part = 1; part <= 4; part++) {
      onProgress({ step: "start", loaded: part, total: 4 });
      await wait(350, signal);
    }
    fail("memory", "1.2 GB");
    fail("apk", "no classes.dex");
    fail("needs", "machine code for arm64");
    fail("crash", "a panic in the stand-in");

    const context = canvas.getContext("2d");
    const [width, height] = wish === "wide" ? [1360, 720] : [720, 1360];
    canvas.width = width;
    canvas.height = height;
    onSize?.({ width, height });
    canvas.tabIndex = 0;
    let turn = 0;
    let paused = false;
    const draw = () => {
      if (!context) return;
      context.fillStyle = "#263b5a";
      context.fillRect(0, 0, width, height);
      context.fillStyle = "#fff";
      context.font = "600 52px sans-serif";
      context.fillText("Stand-in, no app", 60, 120);
      context.save();
      context.translate(width / 2, height / 2);
      context.rotate(turn);
      context.fillRect(-160, -160, 320, 320);
      context.restore();
    };
    draw();
    const timer = setInterval(() => {
      if (paused) return;
      turn += 0.02;
      draw();
    }, 16);
    canvas.addEventListener("pointermove", (event) => {
      if (event.buttons) turn += event.movementX / 100;
    });
    let finish: (end: End) => void = () => {};
    const ended = new Promise<End>((done) => {
      finish = done;
    });
    const end = (why: End) => {
      clearInterval(timer);
      finish(why);
    };
    if (wish === "later-crash")
      setTimeout(() => end({ by: "error", error: new EngineError("crash", "a panic in the stand-in") }), 2500);
    if (wish === "closes") setTimeout(() => end({ by: "app" }), 2500);
    const file = apk instanceof File ? apk.name : "Twist Cubee";
    return {
      app: { label: file, package: "org.example.app", version: "1.0" },
      ended,
      back: () => end({ by: "app" }),
      pause: (now) => {
        paused = now;
      },
      stop: async () => end({ by: "page" }),
    };
  },
};
