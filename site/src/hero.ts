import { mount, peek } from "./peel/stage";

/** The first view: the peel, and the recording in the window. */
export async function mountHero() {
  const element = document.querySelector<HTMLElement>("#stage");
  const video = document.querySelector<HTMLVideoElement>("#recording");
  const toggle = document.querySelector<HTMLButtonElement>("#toggle");
  const pause = document.querySelector<HTMLButtonElement>("#pause");
  if (!element || !video || !toggle || !pause) return;
  const stage = await mount(element);
  if (!stage) return;

  let wanted = !stage.still.matches;
  let near = true;
  const play = () => {
    if (wanted && near && !document.hidden && stage.peel.turns > 0) video.play().catch(() => {});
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

  let off = stage.peel.done;
  const name = () => {
    toggle.textContent = off ? "Put the phone back" : "Take the phone off";
  };
  stage.peel.onTurns = (part) => {
    if (part > 0 === video.paused) play();
    if (off === stage.peel.done) return;
    off = stage.peel.done;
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
  if (import.meta.env.DEV) Object.assign(window, { peel: stage.peel });
}
