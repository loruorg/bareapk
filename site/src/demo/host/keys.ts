/** Keys of the browser as keys of Android. */

/** Bits of `KeyEvent.getMetaState`. */
const SHIFT = 0x1 | 0x40;
const ALT = 0x2 | 0x10;
const CTRL = 0x1000 | 0x2000;

const DIGIT_0 = 7;
const LETTER_A = 29;
const F1 = 131;
const NUMPAD_0 = 144;

const names: Readonly<Record<string, number>> = {
  // A person who wants to go back presses it, and no other key stands for the button of the device.
  Escape: 4,
  Enter: 66,
  Backspace: 67,
  Delete: 112,
  Insert: 124,
  Home: 122,
  End: 123,
  PageUp: 92,
  PageDown: 93,
  ArrowUp: 19,
  ArrowDown: 20,
  ArrowLeft: 21,
  ArrowRight: 22,
  ContextMenu: 82,
};

const characters: Readonly<Record<string, number>> = {
  "*": 17,
  "#": 18,
  ",": 55,
  ".": 56,
  " ": 62,
  "`": 68,
  "-": 69,
  "=": 70,
  "[": 71,
  "]": 72,
  "\\": 73,
  ";": 74,
  "'": 75,
  "/": 76,
  "@": 77,
  "+": 81,
};

const places: Readonly<Record<string, number>> = {
  Space: 62,
  AltLeft: 57,
  AltRight: 58,
  ShiftLeft: 59,
  ShiftRight: 60,
  ControlLeft: 113,
  ControlRight: 114,
  NumpadDivide: 154,
  NumpadMultiply: 155,
  NumpadSubtract: 156,
  NumpadAdd: 157,
  NumpadDecimal: 158,
  NumpadComma: 159,
  NumpadEnter: 160,
  NumpadEqual: 161,
};

function ofPlace(code: string): number | undefined {
  const [, kind, end] = /^(Key|Digit|Numpad)([A-Z0-9])$/.exec(code) ?? [];
  if (!kind || !end) return places[code];
  if (kind === "Key") return LETTER_A + end.charCodeAt(0) - 65;
  return (kind === "Digit" ? DIGIT_0 : NUMPAD_0) + Number(end);
}

/** The key code, or 0 when Android has none. */
export function keyCode(event: KeyboardEvent): number {
  const { key, code } = event;
  if (code.startsWith("Numpad")) return ofPlace(code) ?? 0;
  if (/^[a-z]$/i.test(key)) return LETTER_A + key.toLowerCase().charCodeAt(0) - 97;
  if (/^[0-9]$/.test(key)) return DIGIT_0 + Number(key);
  const [, number] = /^F([1-9]|1[0-2])$/.exec(key) ?? [];
  if (number) return F1 + Number(number) - 1;
  return names[key] ?? characters[key] ?? ofPlace(code) ?? 0;
}

export function metaState(event: KeyboardEvent): number {
  return (event.shiftKey ? SHIFT : 0) | (event.altKey ? ALT : 0) | (event.ctrlKey ? CTRL : 0);
}

/** What the key writes. AltGr counts as Ctrl and Alt together on Windows, and Option writes characters on a Mac. */
export function keyText(event: KeyboardEvent): string | null {
  const isCommand = event.metaKey || (event.ctrlKey && !event.altKey);
  return !isCommand && [...event.key].length === 1 ? event.key : null;
}
