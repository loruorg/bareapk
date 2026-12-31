/** What a person does with the canvas, as requests to the app. */

import { Field } from "./field.ts";
import { keyCode, keyText, metaState } from "./keys.ts";
import { placeOf, type Size } from "./place.ts";

export type Send = (request: Record<string, unknown>) => void;

/** Pixels of the wheel that make one step, and the same for browsers that count in lines. */
const STEP = 100;
const LINES = 3;

/** Listens until the signal comes. `size` gives the pixels of the last picture. */
export function listen(canvas: HTMLCanvasElement, size: () => Size, send: Send, signal: AbortSignal): Field {
  const field = new Field(canvas, send, signal);
  const isOurs = (element: EventTarget | null) => element === canvas || element === field.element;
  /** Numbers of the fingers that are down, as Android counts them from 0. */
  const fingers = new Map<number, number>();
  const on = <K extends keyof HTMLElementEventMap>(name: K, act: (event: HTMLElementEventMap[K]) => void) =>
    canvas.addEventListener(name, act, { signal, passive: false });

  const at = (event: MouseEvent): [number, number] => {
    const { left, top, scale } = placeOf(canvas, size());
    // The page may show the canvas smaller than it is.
    const box = canvas.getBoundingClientRect();
    const zoom = box.width / canvas.clientWidth;
    return [((event.clientX - box.left) / zoom - left) / scale, ((event.clientY - box.top) / zoom - top) / scale];
  };
  const isInside = ([x, y]: [number, number]) => x >= 0 && y >= 0 && x < size().width && y < size().height;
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
    if (event.button !== 0 || fingers.has(event.pointerId) || !isInside(at(event))) return;
    // The browser would select text of the page or give the focus to something else.
    event.preventDefault();
    field.focus();
    canvas.setPointerCapture(event.pointerId);
    const id = free();
    fingers.set(event.pointerId, id);
    pointer(event, "down", id);
  });
  on("pointermove", (event) => {
    const id = fingers.get(event.pointerId);
    if (id !== undefined) {
      const steps = event.getCoalescedEvents?.() ?? [];
      for (const step of steps.length > 0 ? steps : [event]) pointer(step, "move", id);
    } else if (event.pointerType === "mouse") {
      send({ request: "hover", at: at(event) });
    }
  });
  on("pointerup", (event) => {
    release(event, "up");
    // Some phones open their keyboard only while a finger is at work, so a second tap on the field asks for it once more.
    if (event.pointerType === "touch" && field.has(...at(event))) {
      field.element.blur();
      field.focus();
    }
  });
  on("pointercancel", (event) => release(event, "cancel"));
  on("pointerleave", (event) => {
    if (event.pointerType === "mouse" && !fingers.has(event.pointerId)) send({ request: "hover", at: null });
  });
  on("contextmenu", (event) => event.preventDefault());

  on("wheel", (event) => {
    // A person who scrolls the page must not get caught by the app on the way.
    if (event.ctrlKey || !isOurs(document.activeElement)) return;
    event.preventDefault();
    const unit = event.deltaMode === WheelEvent.DOM_DELTA_PIXEL ? STEP : LINES;
    const [x, y] = at(event);
    send({ request: "scroll", x, y, dx: event.deltaX / unit, dy: -event.deltaY / unit });
  });

  const key = (event: KeyboardEvent, down: boolean) => {
    // Tab leaves the canvas, and commands belong to the browser.
    if (event.key === "Tab" || event.metaKey || event.isComposing) return;
    const code = keyCode(event);
    const written = keyText(event);
    // The field gets the text itself, perhaps through an input method.
    if (event.target === field.element && written !== null) return;
    const text = down ? written : null;
    if (code === 0 && text === null) return;
    event.preventDefault();
    send({ request: "keyboard", down, code, meta: metaState(event), text });
  };
  const focus = (event: FocusEvent, focused: boolean) => {
    if (!isOurs(event.relatedTarget)) send({ request: "focus", focused });
  };
  for (const element of [canvas, field.element] as HTMLElement[]) {
    element.addEventListener("keydown", (event) => key(event, true), { signal });
    element.addEventListener("keyup", (event) => key(event, false), { signal });
    element.addEventListener("focus", (event) => focus(event, true), { signal });
    element.addEventListener("blur", (event) => focus(event, false), { signal });
  }
  return field;
}
