import { cube } from "./data/cube";
import { mountDemo } from "./demo/demo";
import type { Engine } from "./demo/engine";
import { FILMS } from "./films";
import { mount, peek, type Stage } from "./peel/stage";

/** The first view: the peel, and what is in the window under it. */
export async function mountHero() {
  const element = document.querySelector<HTMLElement>("#stage");
  const video = document.querySelector<HTMLVideoElement>("#recording");
  if (!element || !video) return;
  const stage = await mount(element);
  if (!stage) return;
  if (import.meta.env.DEV) Object.assign(window, { peel: stage.peel });
  const demo = document.querySelector<HTMLElement>("#demo");
  if (demo && (await runs(demo, stage, video))) return;
  film(stage, video);
}

/** False when this browser cannot run the demo. */
async function runs(demo: HTMLElement, stage: Stage, video: HTMLVideoElement): Promise<boolean> {
  const engine = await pick(demo);
  if (!engine) return false;
  const offer = (ready: boolean) => {
    document.documentElement.classList.toggle("offers-demo", ready);
    for (const id of ["film", "controls"]) document.getElementById(id)?.toggleAttribute("hidden", ready);
  };
  let play: ((plays: boolean) => void) | undefined;
  const ready = mountDemo(demo, stage, engine.engine, engine.own, (plays) => {
    if (!plays && !play) return;
    offer(!plays);
    stage.open = stage.alone = plays;
    if (play) play(plays);
    else play = film(stage, video);
  });
  offer(ready);
  return ready;
}

interface Pick {
  engine: Engine;
  own: { url: URL; name: string; size: number };
}

async function pick(demo: HTMLElement): Promise<Pick | undefined> {
  if (import.meta.env.DEV && demo.dataset.standIn === "true") {
    const { standIn } = await import("./demo/stand-in");
    return { engine: standIn, own: { url: new URL("/cube.apk", location.href), name: cube.name, size: 303_000 } };
  }
  // A page that shows the film does not need the engine and its long list of files.
  if (demo.hidden) return undefined;
  const [{ engineFor }, { FOLDER, offer }] = await Promise.all([import("./demo/host/index.ts"), import("./demo/pack")]);
  const pack = offer(cube.id);
  if (!pack) return undefined;
  const folder = new URL(FOLDER, location.href);
  const { app, parts } = pack;
  const engine = engineFor(parts, folder);
  // The app draws with OpenGL. Better a word now than after the download.
  const lacks = () => [...engine.missing(), ...(hasWebGl() ? [] : (["webgl"] as const))];
  return {
    engine: { ...engine, missing: lacks },
    own: { url: new URL(app.url, folder), name: cube.name, size: app.wire },
  };
}

function hasWebGl(): boolean {
  if (typeof OffscreenCanvas !== "function") return false;
  const context = new OffscreenCanvas(1, 1).getContext("webgl2");
  context?.getExtension("WEBGL_lose_context")?.loseContext();
  return context !== null;
}

/** The recording, with the buttons for it and for the phone. The result takes it away and brings it back. */
function film(stage: Stage, video: HTMLVideoElement): ((plays: boolean) => void) | undefined {
  const { peel, still } = stage;
  const toggle = document.querySelector<HTMLButtonElement>("#toggle");
  const pause = document.querySelector<HTMLButtonElement>("#pause");
  if (!toggle || !pause) return undefined;

  let isOn = true;
  let wanted = !still.matches;
  let near = true;
  const play = () => {
    if (isOn && wanted && near && !document.hidden && peel.turns > 0) video.play().catch(() => {});
    else video.pause();
  };
  const say = () => {
    pause.textContent = wanted ? "Pause the recording" : "Play the recording";
  };
  pause.addEventListener("click", () => {
    wanted = !wanted;
    say();
    play();
  });
  new IntersectionObserver(([entry]) => {
    near = entry?.isIntersecting ?? true;
    play();
  }).observe(video);
  document.addEventListener("visibilitychange", play);
  document.addEventListener(FILMS, play);

  let off = peel.done;
  const name = () => {
    toggle.textContent = off ? "Put the phone back" : "Take the phone off";
  };
  peel.onTurns = (part) => {
    if (part > 0 === video.paused) play();
    if (off === peel.done) return;
    off = peel.done;
    name();
  };
  toggle.addEventListener("click", () => {
    stage.alone = stage.alone && !off;
    stage.bare(!off);
  });
  stage.element.querySelector(".close")?.addEventListener("click", () => {
    if (isOn && off) toggle.click();
  });
  name();
  say();
  toggle.parentElement?.removeAttribute("hidden");
  play();
  peek(stage);
  return (plays) => {
    isOn = plays;
    play();
    if (plays) peek(stage);
  };
}
