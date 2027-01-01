import { restFilms } from "../films";
import { peek, type Stage } from "../peel/stage";
import { type App, type Engine, EngineError, type Progress, type Session } from "./engine";
import { type Cut, clearMark, markApp, takeCut } from "./mark";
import { cutText, errorText, fileText, missingText, readyText } from "./texts";

/** Part of the peel that the download takes off. The start takes the rest, and the first picture lets it fall. */
const DOWNLOADED = 0.9;
/** Width of a turned window, as in `Home.astro`. */
const WIDE = 680;

type State =
  | { kind: "ready"; again: boolean }
  | { kind: "missing"; text: string }
  | { kind: "download"; loaded: number; total: number }
  | { kind: "start" }
  | { kind: "run"; app: App }
  | { kind: "closed"; app: string }
  | { kind: "cut"; cut: Cut }
  /** `hasRun` after the first picture. */
  | { kind: "error"; error: EngineError; app: string; hasRun: boolean };

interface Parts {
  main: HTMLButtonElement;
  back: HTMLButtonElement;
  stop: HTMLButtonElement;
  install: HTMLElement;
  say: HTMLElement;
  bar: HTMLProgressElement;
  own: HTMLElement;
  screen: HTMLCanvasElement;
  under: HTMLElement;
  title: HTMLElement;
}

const NAMES = ["main", "back", "stop", "install", "say", "bar", "own", "screen", "under", "title"] as const;

function find(root: ParentNode, stage: HTMLElement): Parts {
  const found = NAMES.map((name) => {
    const element =
      name === "title"
        ? stage.querySelector(".bar > span")
        : (root.querySelector(`[data-demo="${name}"]`) ?? stage.querySelector(`[data-demo="${name}"]`));
    if (!element) throw new Error(`the page has no part "${name}" of the demo`);
    return [name, element];
  });
  return Object.fromEntries(found) as Parts;
}

/** The demo: the phone is peeled by the bytes that arrive, and the app runs under it. */
export function mountDemo(
  root: HTMLElement,
  stage: Stage,
  engine: Engine,
  own: { url: URL; name: string; size: number },
  /** Plays the recording of the page's own app, for a browser that cannot run or show it, or takes it away again. */
  film: (plays: boolean) => void,
) {
  const { element, peel, still } = stage;
  const parts = find(root, element);
  /** The way for the visitor's own file. */
  const extras = root.querySelectorAll('[data-demo="choose"], [data-demo="note"]');
  const note = root.querySelector('[data-demo="note"]');
  let session: Session | undefined;
  let running: AbortController | undefined;
  let last: URL | File = own.url;
  let ran = false;
  /** A file that came while another app was there. It starts when that one has ended. */
  let next: File | undefined;

  const nameOf = (apk: URL | File) => (apk instanceof File ? apk.name : own.name);

  const show = (state: State) => {
    root.dataset.state = state.kind;
    element.dataset.demo = state.kind;
    const busy = state.kind === "download" || state.kind === "start";
    const runs = state.kind === "run";
    restFilms(busy || runs);
    parts.main.hidden = busy || runs || state.kind === "missing";
    parts.stop.hidden = !busy && !runs;
    parts.back.hidden = !runs;
    parts.own.hidden = busy || runs || state.kind === "missing";
    for (const part of extras) part.toggleAttribute("hidden", busy || runs || state.kind === "missing");
    // The reason of an error needs the place.
    if (state.kind === "error" || state.kind === "cut") note?.toggleAttribute("hidden", true);
    // A program on the computer has what the browser lacks.
    parts.install.hidden = !(
      state.kind === "cut" ||
      (state.kind === "error" && ["needs", "memory", "picture"].includes(state.error.kind))
    );
    parts.screen.tabIndex = runs ? 0 : -1;
    parts.say.textContent = text(state);
    // A screen reader reads the bar when it wants. It would read each change of the text.
    parts.say.ariaLive = state.kind === "download" ? "off" : "polite";
    parts.bar.hidden = !busy;
    if (state.kind === "download") parts.bar.value = state.loaded / state.total;
    if (state.kind === "start") parts.bar.removeAttribute("value");
    const other =
      (state.kind === "cut" && state.cut.isFile) ||
      (last instanceof File && state.kind === "error" && state.error.kind !== "network");
    parts.main.dataset.own = String(other);
    parts.main.textContent = label(state, other);
  };

  const label = (state: State, other: boolean) => {
    if (other) return `Run ${own.name} here`;
    if (state.kind === "error") return state.error.kind === "network" ? "Go on" : "Start again";
    if (state.kind === "closed" || state.kind === "cut") return "Start again";
    return state.kind === "ready" && state.again ? `Run ${own.name} again` : `Run ${own.name} here`;
  };

  const text = (state: State): string => {
    switch (state.kind) {
      case "ready":
        return state.again
          ? "Everything is here already, so nothing is downloaded again."
          : readyText(engine.size + own.size);
      case "missing":
        return state.text;
      case "download":
        return `Downloading: ${(state.loaded / 1e6).toFixed(1)} of ${(state.total / 1e6).toFixed(1)}\u00a0MB`;
      case "start":
        return "All of it is here. The app starts.";
      case "run":
        return last instanceof File
          ? `${state.app.label} ${state.app.version} runs in this browser, without a network. Your file stays here.`
          : "It runs in this browser. Press Free play and drag across the cube to turn a layer. Scramble and Solve are below it.";
      case "closed":
        return `${state.app} has closed itself.`;
      case "cut":
        return cutText(state.cut);
      case "error":
        return errorText(state.error, state.app, hasFilm(state.hasRun));
    }
  };

  const progress = ({ step, loaded, total }: Progress) => {
    const part = total > 0 ? loaded / total : 0;
    if (step === "download") {
      show({ kind: "download", loaded, total });
      if (!still.matches) peel.to(part * DOWNLOADED);
    } else {
      if (root.dataset.state !== "start") show({ kind: "start" });
      if (!still.matches) peel.to(DOWNLOADED + part * (0.985 - DOWNLOADED), 1.5);
    }
  };

  /** A game that turns the device gets a wide window. It never gets wider than its place. */
  const turn = ({ width, height }: { width: number; height: number }) => {
    const wide = width > height;
    element.classList.toggle("wide", wide);
    if (!wide) return;
    const slot = element.querySelector<HTMLElement>(".slot");
    element.style.setProperty("--turned", String(Math.min(1, element.clientWidth / WIDE)));
    element.style.setProperty("--turned-x", `${-(slot?.offsetLeft ?? 0)}px`);
  };

  const pause = () => session?.pause(document.hidden || element.dataset.away === "true");

  /** The recording is for a browser that shows nothing of the page's own app. Who has seen it run can start it again. */
  const hasFilm = (hasRun: boolean) => !hasRun && !(last instanceof File);

  const fail = (error: EngineError, app: string, hasRun: boolean) => {
    if (error.kind === "crash") console.error(error.message);
    show({ kind: "error", error, app, hasRun });
    if (!hasFilm(hasRun) || !["crash", "picture"].includes(error.kind)) return;
    // The recording is below the canvases of the app.
    element.classList.remove("live", "wide");
    stage.bare(false);
    film(true);
  };

  const start = async (apk: URL | File): Promise<void> => {
    if (running) return;
    last = apk;
    const app = nameOf(apk);
    const control = new AbortController();
    running = control;
    markApp({ app, isFile: apk instanceof File });
    film(false);
    stage.open = stage.alone = false;
    element.classList.toggle("other", apk instanceof File);
    element.classList.remove("live", "wide");
    parts.title.textContent = app;
    show({ kind: "download", loaded: 0, total: engine.size + (apk instanceof File ? 0 : own.size) });
    if (peel.done) stage.bare(false);
    try {
      // The click must reach the engine without a wait, else the browser gives no sound.
      const started = engine.start({
        canvas: parts.screen,
        under: parts.under,
        apk,
        dark: matchMedia("(prefers-color-scheme: dark)").matches,
        // The engine can still have a message on its way when the start is over.
        onProgress: (now) => {
          if (running === control) progress(now);
        },
        onSize: (size) => {
          if (running === control || session) turn(size);
        },
        signal: control.signal,
      });
      bringIntoView();
      session = await started;
    } catch (reason) {
      running = undefined;
      clearMark();
      if (control.signal.aborted) return rest();
      const error = reason instanceof EngineError ? reason : new EngineError("crash", String(reason));
      if (!(reason instanceof EngineError)) console.error(reason);
      // After a break in the network it goes on where it was. In all other cases the phone stays on the app.
      if (error.kind !== "network") stage.bare(false);
      return fail(error, app, false);
    }
    running = undefined;
    ran = true;
    element.classList.add("live");
    parts.title.textContent = session.app.label;
    stage.bare(true);
    show({ kind: "run", app: session.app });
    parts.screen.focus({ preventScroll: true });
    pause();
    const end = await session.ended;
    session = undefined;
    clearMark();
    if (end.by === "page" || next) return rest();
    const name = parts.title.textContent ?? app;
    if (end.by === "app") show({ kind: "closed", app: name });
    else fail(end.error, name, true);
    parts.main.focus({ preventScroll: true });
  };

  /** Back to the whole phone, or on to the file that waits. */
  const rest = (): Promise<void> | undefined => {
    const file = next;
    next = undefined;
    if (file) return start(file);
    element.classList.remove("live", "wide", "other");
    parts.title.textContent = own.name;
    last = own.url;
    stage.bare(false);
    show({ kind: "ready", again: ran });
    parts.main.focus({ preventScroll: true });
    return undefined;
  };

  /** On a small screen the phone is below the button. The button for the stop stays in the view when both fit. */
  const bringIntoView = () => {
    const box = element.querySelector(".slot")?.getBoundingClientRect();
    if (!box || (box.top >= 0 && box.bottom <= innerHeight + box.height * 0.05)) return;
    // The words are above the phone or beside it.
    const above = Math.min(root.getBoundingClientRect().top, box.top);
    const both = box.bottom - above + 24 <= innerHeight;
    const top = both ? above - 12 : box.top - Math.max(12, (innerHeight - box.height) / 2);
    scrollTo({ top: scrollY + top, behavior: still.matches ? "auto" : "smooth" });
  };

  const press = () => {
    const other = root.dataset.state === "error" && parts.main.dataset.own === "true";
    start(other ? own.url : last);
  };
  parts.main.addEventListener("click", press);
  stage.tap = () => {
    if (!parts.main.hidden) press();
  };
  parts.stop.addEventListener("click", () => (session ? session.stop() : running?.abort()));
  element.querySelector(".close")?.addEventListener("click", () => {
    if (session) session.stop();
    else if (peel.done && !running) rest();
  });
  parts.back.addEventListener("click", () => {
    session?.back();
    parts.screen.focus({ preventScroll: true });
  });
  const missing = engine.missing();
  if (missing.length) {
    root.hidden = false;
    show({ kind: "missing", text: missingText(missing) });
    return false;
  }

  takeFiles(root, element, parts.say, (file) => {
    if (!session && !running) {
      start(file);
      return;
    }
    next = file;
    if (session) session.stop();
    else running?.abort();
  });
  document.addEventListener("visibilitychange", pause);
  // This does not come when the browser ends the page.
  addEventListener("pagehide", clearMark);
  new IntersectionObserver(([entry]) => {
    element.dataset.away = String(!(entry?.isIntersecting ?? true));
    pause();
  }).observe(parts.screen);

  root.hidden = false;
  stage.open = stage.alone = false;
  show({ kind: "ready", again: false });
  void takeCut().then((cut) => {
    if (cut && root.dataset.state === "ready") show({ kind: "cut", cut });
  });
  if (root.classList.contains("pressed")) press();
  if (still.matches) peel.restore();
  else peek(stage);
  return true;
}

/** An APK from the visitor's own computer, when the page offers that. All of the page takes it, so a miss opens nothing. */
function takeFiles(root: HTMLElement, element: HTMLElement, say: HTMLElement, open: (file: File) => void) {
  const choose = root.querySelector<HTMLButtonElement>('[data-demo="choose"]');
  const input = root.querySelector<HTMLInputElement>('[data-demo="file"]');
  if (!choose || !input) return;
  choose.addEventListener("click", () => input.click());
  input.addEventListener("change", () => {
    const [file] = input.files ?? [];
    input.value = "";
    if (file) open(file);
  });
  let before: string | null = null;
  const files = (event: DragEvent) => event.dataTransfer?.types.includes("Files") ?? false;
  const over = (now: boolean) => {
    if (element.classList.contains("over") === now) return;
    element.classList.toggle("over", now);
    if (now) {
      before = say.textContent;
      say.textContent = fileText;
    } else if (before !== null) say.textContent = before;
  };
  document.addEventListener("dragover", (event) => {
    if (!files(event)) return;
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
    over(true);
  });
  document.addEventListener("dragleave", (event) => {
    if (!event.relatedTarget) over(false);
  });
  document.addEventListener("drop", (event) => {
    if (!files(event)) return;
    event.preventDefault();
    over(false);
    const [file] = event.dataTransfer?.files ?? [];
    if (file) open(file);
  });
}
