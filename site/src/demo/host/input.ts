/** What a person does with the canvas, as requests to the app. */

import { keyCode, keyText, metaState } from "./keys.ts";

export type Send = (request: Record<string, unknown>) => void;

/** Pixels of the wheel that make one step, and the same for browsers that count in lines. */
const STEP = 100;
const LINES = 3;

export interface Size {
  readonly width: number;
  readonly height: number;
}

/** Listens until the signal comes. `size` gives the pixels of the last picture. */
export function listen(canvas: HTMLCanvasElement, size: () => Size, send: Send, signal: AbortSignal): void {
  /** Numbers of the fingers that are down, as Android counts them from 0. */
  const fingers = new Map<number, number>();
  const on = <K extends keyof HTMLElementEventMap>(name: K, act: (event: HTMLElementEventMap[K]) => void) =>
    canvas.addEventListener(name, act, { signal, passive: false });

  const at = (event: MouseEvent): [number, number] => {
    // The page may show the canvas smaller than it is.
    const box = canvas.getBoundingClientRect();
    const { width, height } = size();
    return [((event.clientX - box.left) * width) / box.width, ((event.clientY - box.top) * height) / box.height];
  };
  const pointer = (event: PointerEvent, action: string, id: number) => {
    const [x, y] = at(event);
    const pressure = event.pointerType === "mouse" || event.pressure === 0 ? 1 : event.pressure;
    send({ request: "pointer", action, id, x, y, pressure });
  };
  const free = () => {
    const used = new Set(fingers.values());
    let id = 0;
    while (used.has(id)) id++;
    return id;
  };
  const release = (event: PointerEvent, action: "up" | "cancel") => {
    const id = fingers.get(event.pointerId);
    if (id === undefined) return;
    fingers.delete(event.pointerId);
    pointer(event, action, id);
  };

  on("pointerdown", (event) => {
    if (event.button !== 0 || fingers.has(event.pointerId)) return;
    // The browser would select text of the page or give the focus to something else.
    event.preventDefault();
    canvas.focus({ preventScroll: true });
    canvas.setPointerCapture(event.pointerId);
    const id = free();
    fingers.set(event.pointerId, id);
    pointer(event, "down", id);
  });
  on("pointermove", (event) => {
    const id = fingers.get(event.pointerId);
    if (id !== undefined) {
      for (const step of event.getCoalescedEvents?.() ?? [event]) pointer(step, "move", id);
    } else if (event.pointerType === "mouse") {
      send({ request: "hover", at: at(event) });
    }
  });
  on("pointerup", (event) => release(event, "up"));
  on("pointercancel", (event) => release(event, "cancel"));
  on("pointerleave", (event) => {
    if (event.pointerType === "mouse" && !fingers.has(event.pointerId)) send({ request: "hover", at: null });
  });
  on("contextmenu", (event) => event.preventDefault());

  on("wheel", (event) => {
    // A person who scrolls the page must not get caught by the app on the way.
    if (event.ctrlKey || document.activeElement !== canvas) return;
    event.preventDefault();
    const unit = event.deltaMode === WheelEvent.DOM_DELTA_PIXEL ? STEP : LINES;
    const [x, y] = at(event);
    send({ request: "scroll", x, y, dx: event.deltaX / unit, dy: -event.deltaY / unit });
  });

  const key = (event: KeyboardEvent, down: boolean) => {
    // Tab leaves the canvas, and commands belong to the browser.
    if (event.key === "Tab" || event.metaKey || event.isComposing) return;
    const code = keyCode(event);
    const text = down ? keyText(event) : null;
    if (code === 0 && text === null) return;
    event.preventDefault();
    send({ request: "keyboard", down, code, meta: metaState(event), text });
  };
  on("keydown", (event) => key(event, true));
  on("keyup", (event) => key(event, false));
  on("focus", () => send({ request: "focus", focused: true }));
  on("blur", () => send({ request: "focus", focused: false }));
}
