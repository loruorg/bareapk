/**
 * A text field that nobody sees, beside the canvas. It has the focus while a text field of the app has it, so that input methods
 * and the keyboard of a phone work.
 */

import type { Send } from "./input.ts";
import { placeOf, type Size } from "./place.ts";

export interface Area {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

const DELETE_BACK = 67;
const DELETE_FORWARD = 112;
const ENTER = 66;

/** A keyboard on glass sends nothing for a deletion in an empty field, so there is always something on both sides. */
const FILLED = "  ";

export class Field {
  readonly element = document.createElement("textarea");
  readonly #canvas: HTMLCanvasElement;
  readonly #send: Send;
  #area: Area | undefined;
  #isComposing = false;
  #composing: string | undefined;

  constructor(canvas: HTMLCanvasElement, send: Send, signal: AbortSignal) {
    this.#canvas = canvas;
    this.#send = send;
    const { element } = this;
    element.tabIndex = -1;
    element.autocomplete = "off";
    element.spellcheck = false;
    element.setAttribute("autocorrect", "off");
    element.setAttribute("aria-label", canvas.getAttribute("aria-label") ?? "Text for the app");
    // A phone enlarges the page for text that is smaller than this.
    element.style.cssText =
      "position:absolute;margin:0;border:0;padding:0;opacity:0;font-size:16px;resize:none;overflow:hidden;pointer-events:none";
    this.#fill();
    element.addEventListener("beforeinput", (event) => this.#before(event), { signal });
    element.addEventListener("compositionstart", () => this.#compose(undefined), { signal });
    element.addEventListener("compositionupdate", (event) => this.#compose(event.data), { signal });
    element.addEventListener("compositionend", (event) => this.#composed(event.data), { signal });
    element.addEventListener("input", () => this.#fill(), { signal });
    canvas.after(element);
    signal.addEventListener("abort", () => element.remove());
  }

  get isEditing(): boolean {
    return this.#area !== undefined;
  }

  /** Whether this pixel belongs to the text field of the app. */
  has(x: number, y: number): boolean {
    const area = this.#area;
    return area !== undefined && x >= area.left && x < area.right && y >= area.top && y < area.bottom;
  }

  /** The text field of the app that has the focus, or none. */
  edit(area: Area | undefined, size: Size): void {
    this.#area = area;
    const isOurs = document.activeElement === this.#canvas || document.activeElement === this.element;
    if (area) {
      // The window of an input method opens beside this place.
      const { left, top, scale } = placeOf(this.#canvas, size);
      const { style } = this.element;
      style.left = `${this.#canvas.offsetLeft + left + area.left * scale}px`;
      style.top = `${this.#canvas.offsetTop + top + area.top * scale}px`;
      style.width = `${Math.max((area.right - area.left) * scale, 1)}px`;
      style.height = `${Math.max((area.bottom - area.top) * scale, 1)}px`;
    }
    if (isOurs) this.focus();
  }

  /** Gives the focus to what stands for the app now. */
  focus(): void {
    (this.#area ? this.element : this.#canvas).focus({ preventScroll: true });
  }

  #fill(): void {
    if (this.#isComposing) return;
    this.element.value = FILLED;
    this.element.setSelectionRange(1, 1);
  }

  #compose(text: string | undefined): void {
    this.#isComposing = true;
    // The last text comes twice.
    if (text !== undefined && text !== this.#composing) this.#send({ request: "compose", text });
    this.#composing = text;
  }

  #composed(text: string): void {
    this.#isComposing = false;
    this.#composing = undefined;
    this.#send(text === "" ? { request: "compose", text } : { request: "text", text });
    this.#fill();
  }

  #before(event: InputEvent): void {
    if (this.#isComposing || event.isComposing) return;
    const press = (code: number) => this.#send({ request: "key", action: "press", code, meta: 0 });
    const text = event.data ?? event.dataTransfer?.getData("text/plain") ?? "";
    if (event.inputType === "insertLineBreak" || event.inputType === "insertParagraph") press(ENTER);
    else if (event.inputType.startsWith("deleteContentForward")) press(DELETE_FORWARD);
    else if (event.inputType.startsWith("delete")) press(DELETE_BACK);
    else if (event.inputType.startsWith("insert") && text !== "") this.#send({ request: "text", text });
    event.preventDefault();
  }
}
