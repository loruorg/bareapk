import { type Place, RADIUS } from "./coil";
import { Peel } from "./peel";
import { type Colors, TURNS } from "./strip";

/** Part of the peel that comes off by itself, so that the visitor sees what the phone is. */
const PEEK = 0.24;

const NAMES = {
  body: "--body",
  screen: "--screen",
  a: "--a",
  b: "--b",
  c: "--c",
  glyph: "--glyph",
  inner: "--pith",
  juice: "--juice",
  shade: "--shade",
} as const;

export interface Stage {
  readonly element: HTMLElement;
  readonly peel: Peel;
  /** True while the visitor wants no motion. */
  readonly still: MediaQueryList;
  /** Takes the phone off or puts it back, with motion only if the visitor wants it. */
  bare(off: boolean): void;
  /** The visitor can pull the phone off. In the demo the bytes do it. */
  open: boolean;
  /** A click on a phone that is not `open`. */
  tap: (() => void) | undefined;
  /** The first look and the scroll take the phone off by themselves, until the visitor decides. */
  alone: boolean;
}

export async function mount(element: HTMLElement): Promise<Stage | undefined> {
  const canvas = element.querySelector<HTMLCanvasElement>(".peel");
  const skin = element.querySelector<SVGSVGElement>(".skin");
  const slot = element.querySelector<HTMLElement>(".slot");
  if (!canvas || !skin || !slot) return undefined;

  const place = (): Place => {
    const base = canvas.getBoundingClientRect();
    const phone = skin.getBoundingClientRect();
    const bare = slot.getBoundingClientRect();
    const radius = phone.width * RADIUS;
    const right = base.width - radius * 0.7;
    const beside = bare.right - base.left + radius * 0.9;
    // A narrow page has no floor beside the app. There it is below.
    const free = right - beside > phone.width * 0.8 ? beside : radius * 0.7;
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
      room: {
        floor: base.height - radius * 1.05,
        left: Math.max(radius, phone.left - base.left - radius * 1.6),
        right,
        free,
      },
    };
  };
  const colors = () => {
    const probe = document.createElement("i");
    // A transition would answer with the color before.
    probe.style.transition = "none";
    element.append(probe);
    const read = (name: string) => {
      probe.style.color = `var(${name})`;
      return getComputedStyle(probe).color;
    };
    const result = Object.fromEntries(Object.entries(NAMES).map(([key, name]) => [key, read(name)]));
    probe.remove();
    return result as unknown as Colors;
  };

  const peel = new Peel(canvas, place());
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  let sharp = 2;
  const dress = () => peel.dress(skin, colors(), place(), Math.min(sharp, devicePixelRatio || 1));
  peel.onSlow = () => {
    if (sharp > 1 && devicePixelRatio > 1) {
      sharp = 1;
      dress();
    } else peel.smooth = false;
  };
  const stage: Stage = {
    element,
    peel,
    still,
    open: true,
    tap: undefined,
    alone: true,
    bare(off) {
      if (!still.matches) peel.to(off ? 1 : 0);
      else if (off) peel.finish();
      else peel.restore();
    },
  };

  await dress();
  if (still.matches) peel.finish();
  element.classList.remove("whole");
  element.classList.add("ready");

  let size = `${element.clientWidth}x${element.clientHeight}`;
  new ResizeObserver(() => {
    const now = `${element.clientWidth}x${element.clientHeight}`;
    if (now === size) return;
    size = now;
    dress();
  }).observe(element);
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", dress);
  new IntersectionObserver(([entry]) => peel.show(entry?.isIntersecting ?? true)).observe(canvas);

  pull(stage, canvas);
  scroll(stage);
  return stage;
}

/** The first look: a part of the phone comes off by itself. */
export function peek(stage: Stage) {
  if (stage.still.matches) return;
  setTimeout(() => {
    if (stage.peel.goal === 0) stage.peel.to(PEEK, 1.7);
  }, 450);
}

/** Pulls the peel off the phone, and grabs it when it is off. */
function pull(stage: Stage, canvas: HTMLCanvasElement) {
  const { element, peel, still } = stage;
  const point = (event: { clientX: number; clientY: number }) => {
    const base = canvas.getBoundingClientRect();
    return [event.clientX - base.left, event.clientY - base.top] as const;
  };
  const under = (event: PointerEvent | Touch) => (still.matches ? undefined : peel.at(...point(event)));

  element.addEventListener("pointermove", (event) => {
    if (event.pointerType !== "mouse" || event.buttons) return;
    element.classList.toggle("grab", under(event) !== undefined);
  });
  // A finger on the peel moves the peel. Everywhere else it scrolls the page.
  element.addEventListener(
    "touchstart",
    (event) => {
      const [finger, second] = event.touches;
      if (peel.done && (event.target as Element).closest(".window")) return;
      if (finger && !second && under(finger) === "peel") event.preventDefault();
    },
    { passive: false },
  );
  element.addEventListener("pointerdown", (down) => {
    if (down.button !== 0 || (down.target as Element).closest("button, a")) return;
    // The app under a peel that is off gets its own clicks.
    if (peel.done && (down.target as Element).closest(".window")) return;
    const what = under(down);
    if (!what) return;
    if (what === "phone" && !stage.open) {
      const click = (up: PointerEvent) => {
        if (Math.hypot(up.clientX - down.clientX, up.clientY - down.clientY) < 8) stage.tap?.();
      };
      element.addEventListener("pointerup", click, { once: true });
      element.addEventListener("pointercancel", () => element.removeEventListener("pointerup", click), { once: true });
      return;
    }
    down.preventDefault();
    element.setPointerCapture(down.pointerId);
    element.classList.add("grabbing");
    const [x, y] = point(down);
    const start = peel.turns;
    const { clientWidth, clientHeight } = element;
    let far = 0;
    if (what === "peel") peel.grab(x, y);
    const move = (event: PointerEvent) => {
      const [nowX, nowY] = point(event);
      far = Math.max(far, Math.hypot(nowX - x, nowY - y));
      if (what === "peel") {
        peel.drag(nowX, nowY);
        // A strong pull also takes more of the phone off.
        if (stage.open && !peel.done && far > 60)
          peel.to(Math.max(peel.goal / TURNS, Math.min(1, start / TURNS + (far - 60) / 420)), 5);
        return;
      }
      const way = (nowX - x) / Math.min(clientWidth, 420) + (nowY - y) / Math.min(clientHeight, 700);
      peel.to((start + way * TURNS * 0.8) / TURNS, 9);
    };
    const end = () => {
      element.removeEventListener("pointermove", move);
      element.classList.remove("grabbing");
      peel.release();
      if (!stage.open || peel.done) return;
      // A click takes the phone off. After a pull it goes on, or back when the pull was short.
      peel.to(far < 6 || peel.goal / TURNS > 0.42 ? 1 : PEEK);
    };
    element.addEventListener("pointermove", move);
    element.addEventListener("pointerup", end, { once: true });
    element.addEventListener("pointercancel", end, { once: true });
  });
}

/** The page pulls too: the peel swings with the scroll and comes off on the way down. */
function scroll(stage: Stage) {
  const { element, peel, still } = stage;
  let last = scrollY;
  addEventListener(
    "scroll",
    () => {
      const way = scrollY - last;
      last = scrollY;
      if (still.matches) return;
      peel.push(0, Math.max(-420, Math.min(420, way * 9)));
      if (!stage.alone || peel.done || way < 0) return;
      const box = element.getBoundingClientRect();
      const gone = (innerHeight * 0.95 - box.bottom) / (innerHeight * 0.45);
      if (scrollY > 30 && gone > 0) peel.to(Math.max(peel.goal / TURNS, Math.min(1, PEEK + gone)));
    },
    { passive: true },
  );
}
