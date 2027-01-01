/** Ten windows on a desk: they come out of one pile while the page scrolls, and the visitor moves and closes them. */

import { FILMS, filmsRest } from "./films";

/** Median time from a start of a tested app to its first picture, in milliseconds. */
const START = 26;

export function mountDesk(desk: HTMLElement) {
  const area = desk.querySelector<HTMLElement>(".area");
  const count = desk.querySelector<HTMLElement>(".count");
  const status = count?.querySelector("p");
  const again = count?.querySelector<HTMLButtonElement>(".again");
  const pause = count?.querySelector<HTMLButtonElement>(".pause");
  if (!area || !count || !status || !again || !pause) return;
  const spots = [...area.querySelectorAll<HTMLElement>(".spot")].map((element) => ({ element, x: 0, y: 0 }));
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  let top = 2 * spots.length;
  let open = 1;

  desk.classList.add("live");
  count.hidden = false;

  let wants = !still.matches;
  let near = false;
  const play = () => {
    for (const { element } of spots)
      for (const video of element.querySelectorAll("video"))
        if (wants && near && !element.classList.contains("closed")) video.play().catch(() => {});
        else video.pause();
    pause.textContent = wants ? "Pause the recordings" : "Play the recordings";
    // It keeps its place, so that nothing below it moves.
    pause.style.visibility = filmsRest() ? "hidden" : "";
  };
  pause.addEventListener("click", () => {
    wants = !wants;
    play();
  });
  new IntersectionObserver(([entry]) => {
    near = entry?.isIntersecting ?? true;
    play();
  }).observe(area);

  document.addEventListener(FILMS, play);

  const say = () => {
    const now = spots.filter(({ element }) => !element.classList.contains("closed")).length;
    const words = ["All windows are closed.", "1 window, 1 program."];
    status.textContent = words[now] ?? `${now} windows, ${now} programs. Close one, and the others go on.`;
    again.hidden = now === spots.length;
    play();
  };

  /** `open` goes from 0, one pile, to 1, each window in its place. */
  const lay = () => {
    const middle = area.clientWidth / 2;
    for (const [index, { element, x, y }] of spots.entries()) {
      const own = Math.min(1, Math.max(0, open * 1.35 - Math.abs(index - 4.5) * 0.035));
      const ease = 1 - (1 - own) ** 3;
      const home = middle - element.offsetLeft - element.offsetWidth / 2;
      const left = home * (1 - ease) + (index - 4.5) * 5 * (1 - ease);
      const center = (area.clientHeight - element.offsetHeight) / 2;
      const down = (center - element.offsetTop + (index - 4.5) * 3) * (1 - ease);
      element.style.transform = `translate3d(${(left + x).toFixed(1)}px, ${(down + y).toFixed(1)}px, 0)`;
    }
  };

  let wanted = 1;
  let frame = 0;
  const follow = () => {
    frame = 0;
    open += (wanted - open) * 0.16;
    if (Math.abs(wanted - open) < 0.002) open = wanted;
    lay();
    if (open !== wanted) frame = requestAnimationFrame(follow);
  };
  let used = still.matches;
  const scroll = () => {
    const top = area.getBoundingClientRect().top / innerHeight;
    if (!used && top > 1 && top < 1.7) {
      // The pile is made shortly before the visitor comes. A page that nobody scrolls shows every window.
      used = true;
      open = wanted = 0;
      lay();
    }
    if (open === 1 && wanted === 1) return;
    // The last window is in its place before the lower end of the area is in the view. Once they are out, they stay.
    wanted = Math.max(wanted, Math.min(1, Math.max(0, (0.97 - top) / 0.42)));
    if (wanted !== open && frame === 0) frame = requestAnimationFrame(follow);
  };
  addEventListener("scroll", scroll, { passive: true });
  scroll();
  addEventListener("resize", lay);

  for (const spot of spots) {
    const { element } = spot;
    element.addEventListener("pointerdown", (down) => {
      element.style.zIndex = String(++top);
      if (down.button !== 0 || (down.target as Element).closest("button")) return;
      const from = { x: down.clientX - spot.x, y: down.clientY - spot.y };
      element.setPointerCapture(down.pointerId);
      const move = (event: PointerEvent) => {
        spot.x = event.clientX - from.x;
        spot.y = event.clientY - from.y;
        lay();
      };
      const end = () => element.removeEventListener("pointermove", move);
      element.addEventListener("pointermove", move);
      element.addEventListener("pointerup", end, { once: true });
      element.addEventListener("pointercancel", end, { once: true });
    });
    element.querySelector(".close")?.addEventListener("click", () => {
      const next = [...spots.slice(spots.indexOf(spot) + 1), ...spots].find(
        (other) => other !== spot && !other.element.classList.contains("closed"),
      );
      const focused = element.contains(document.activeElement);
      element.classList.add("closed");
      say();
      if (focused) (next?.element.querySelector<HTMLElement>(".close") ?? again).focus({ preventScroll: true });
    });
  }
  again.addEventListener("click", () => {
    const closed = spots.filter(({ element }) => element.classList.contains("closed"));
    for (const [index, { element }] of closed.entries())
      setTimeout(
        () => {
          element.classList.remove("closed");
          say();
        },
        START * (index + 1),
      );
  });
}
