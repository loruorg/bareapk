import { mountDemo } from "./demo/demo";
import type { Engine } from "./demo/engine";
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
  if (demo && (await runs(demo, stage))) return;
  film(stage, video);
}

/** False when this browser cannot run the demo. */
async function runs(demo: HTMLElement, stage: Stage): Promise<boolean> {
  const engine = await pick(demo);
  if (!engine) return false;
  const ready = mountDemo(demo, stage, engine.engine, engine.own);
  if (ready) for (const id of ["film", "controls"]) document.getElementById(id)?.setAttribute("hidden", "");
  return ready;
}

interface Pick {
  engine: Engine;
  own: { url: URL; name: string; size: number };
}

async function pick(demo: HTMLElement): Promise<Pick | undefined> {
  if (import.meta.env.DEV && demo.dataset.standIn === "true") {
    const { standIn } = await import("./demo/stand-in");
    return { engine: standIn, own: { url: new URL("/cube.apk", location.href), name: "Twist Cubee", size: 303_000 } };
  }
  return undefined;
}

/** The recording, with the buttons for it and for the phone. */
function film(stage: Stage, video: HTMLVideoElement) {
  const { peel, still } = stage;
  const toggle = document.querySelector<HTMLButtonElement>("#toggle");
  const pause = document.querySelector<HTMLButtonElement>("#pause");
  if (!toggle || !pause) return;

  let wanted = !still.matches;
  let near = true;
  const play = () => {
    if (wanted && near && !document.hidden && peel.turns > 0) video.play().catch(() => {});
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
  name();
  say();
  toggle.parentElement?.removeAttribute("hidden");
  play();
  peek(stage);
}
