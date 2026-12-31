import { Peel, type Place } from "./peel";
import type { Colors } from "./strip";

const resolve = (element: Element, name: string) => {
  const probe = document.createElement("i");
  probe.style.cssText = `display:none;color:var(${name})`;
  element.append(probe);
  const color = getComputedStyle(probe).color;
  probe.remove();
  return color;
};

export function mount(stage: HTMLElement) {
  const canvas = stage.querySelector("canvas");
  const skin = stage.querySelector<SVGSVGElement>(".skin");
  const app = stage.querySelector<HTMLElement>(".window");
  if (!canvas || !skin || !app) return;
  const still = matchMedia("(prefers-reduced-motion: reduce)");

  const place = (): Place => {
    const base = canvas.getBoundingClientRect();
    const phone = skin.getBoundingClientRect();
    const bare = app.getBoundingClientRect();
    const radius = phone.width * 0.19;
    return {
      x: phone.left - base.left,
      y: phone.top - base.top,
      width: phone.width,
      height: phone.height,
      app: {
        x: bare.left - base.left,
        y: bare.top - base.top,
        width: bare.width,
        height: bare.height,
        radius: 14 * (bare.width / 360),
      },
      room: { floor: base.height - radius, left: phone.left - base.left - radius * 1.6, right: base.width - radius },
    };
  };
  const colors = (): Colors => ({
    body: resolve(stage, "--body"),
    screen: resolve(stage, "--screen"),
    a: resolve(stage, "--a"),
    b: resolve(stage, "--b"),
    c: resolve(stage, "--c"),
    glyph: resolve(stage, "--glyph"),
    inner: resolve(stage, "--pith"),
    juice: resolve(stage, "--ripe"),
  });

  const peel = new Peel(canvas, place());
  Object.assign(window, { peel });
  const dress = () => peel.dress(skin, colors(), place(), Math.min(2, devicePixelRatio));
  dress().then(() => {
    stage.classList.remove("whole");
    if (still.matches) peel.finish();
    else {
      peel.draw();
      setTimeout(() => peel.to(0.24, 1.6), 500);
    }
  });
}
