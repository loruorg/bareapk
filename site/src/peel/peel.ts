import { type Pin, type Room, Rope } from "./rope";
import { BANDS, type Colors, cut, knife, type Strip, TURNS } from "./strip";

/** Radius of the coil, and the way that one turn of it hangs down, as parts of the width of the phone. */
const RADIUS = 0.19;
const PITCH = 0.4;
const LYING = 0.27;
/** Width of the strip in the coil, as a part of its width on the phone. It bends and looks narrower. */
const NARROW = 0.86;
/** How far the viewer looks into the coil from above. */
const TILT = 0.3;
/** Fastest peeling in turns a second. */
const HURRY = 3.4;

interface Slice {
  x: number;
  y: number;
  /** Down along the coil. */
  tx: number;
  ty: number;
  /** 1 toward the viewer, -1 away. */
  front: number;
  side: number;
  behind: boolean;
}

export interface Place {
  /** The phone in pixels of the canvas. */
  x: number;
  y: number;
  width: number;
  height: number;
  /** The bare app, which hides what goes behind it. */
  app: { x: number; y: number; width: number; height: number; radius: number };
  room: Room;
}

export class Peel {
  /** Turns that are cut, from 0 to TURNS. */
  turns = 0;
  /** Where the knife goes. */
  goal = 0;
  onTurns: ((part: number) => void) | undefined;

  readonly #canvas: HTMLCanvasElement;
  readonly #context: CanvasRenderingContext2D;
  readonly #rope = new Rope();
  readonly #behind: boolean[] = [];
  #strip: Strip | undefined;
  #place: Place;
  #scale = 1;
  #loose = false;
  #back = 0;
  /** 0 for the hanging coil, 1 for the one on the floor. */
  #rolled = 0;
  /** How much a short peel keeps its direction downward. */
  #stiff = 0;
  #hold: Pin | undefined;
  #frame = 0;
  #last = 0;
  #quiet = 0;
  #shown = true;
  #speed = HURRY;

  constructor(canvas: HTMLCanvasElement, place: Place) {
    const context = canvas.getContext("2d");
    if (!context) throw new Error("this browser gives no 2D canvas");
    this.#canvas = canvas;
    this.#context = context;
    this.#place = place;
  }

  get done() {
    return this.#loose;
  }

  /** Takes a new size or new colors. The peel keeps its state. */
  async dress(skin: SVGSVGElement, colors: Colors, place: Place, scale: number) {
    const before = this.#place;
    this.#strip = await cut(skin, colors, place.width, place.height, scale);
    this.#scale = scale;
    this.#place = place;
    this.#canvas.width = Math.round(this.#canvas.clientWidth * scale);
    this.#canvas.height = Math.round(this.#canvas.clientHeight * scale);
    const moved = before.width !== place.width || before.x !== place.x || before.y !== place.y;
    if (moved || this.turns === 0) {
      const hinge = this.#hinge();
      this.#rope.place(this.#loose ? place.x + place.width * 1.1 : hinge.x, this.#loose ? place.room.floor - 60 : hinge.y);
    }
    this.wake();
  }

  /** Goes to a part of the whole peel, from 0 to 1. */
  to(part: number, speed = HURRY) {
    this.goal = Math.min(1, Math.max(0, part)) * TURNS;
    this.#speed = speed;
    this.wake();
  }

  /** Puts the peel at once where it ends: beside the bare app. */
  finish() {
    this.turns = this.goal = TURNS;
    this.#loose = true;
    this.#rolled = 1;
    const place = this.#place;
    this.#rope.place(place.x + place.width * 1.25, place.room.floor - 40);
    this.#behind.fill(false);
    for (let i = 0; i < 500; i++) this.#rope.step(1 / 120, this.#length(), place.room, [], place.x + place.width * 1.25);
    this.draw();
    this.onTurns?.(1);
  }

  /** A push from outside, such as the scrolling of the page. Pixels a second. */
  push(x: number, y: number) {
    if (this.turns === 0) return;
    this.#rope.push(x, y);
    this.wake();
  }

  show(shown: boolean) {
    this.#shown = shown;
    if (shown) this.wake();
  }

  wake() {
    this.#quiet = 0;
    if (this.#frame || !this.#shown || !this.#strip) return;
    this.#last = performance.now();
    this.#frame = requestAnimationFrame(this.#tick);
  }

  /** What is under a point of the canvas. */
  at(x: number, y: number): "peel" | "phone" | undefined {
    const { width, x: left, y: top, height } = this.#place;
    const reach = width * RADIUS * 1.5;
    if (this.turns > 0.3 && this.#nearest(x, y).distance < reach) return "peel";
    if (this.#loose || x < left || x > left + width || y < top || y > top + height) return undefined;
    return y - top > this.#edge((x - left) / width) ? "phone" : undefined;
  }

  grab(x: number, y: number) {
    this.#hold = { index: this.#nearest(x, y).index, x, y };
    this.wake();
  }

  drag(x: number, y: number) {
    if (!this.#hold) return;
    this.#hold.x = x;
    this.#hold.y = y;
    this.wake();
  }

  release() {
    this.#hold = undefined;
    this.wake();
  }

  #nearest(x: number, y: number) {
    let index = 0;
    let distance = Number.POSITIVE_INFINITY;
    for (let i = 0; i < this.#rope.points; i++) {
      const now = Math.hypot(this.#rope.x[i] - x, this.#rope.y[i] - y);
      if (now < distance) {
        distance = now;
        index = i;
      }
    }
    return { index, distance };
  }

  /** Length of the strip that is off the phone. */
  #off() {
    const { turn, x } = knife(this.turns);
    return (turn + x) * this.#place.width;
  }

  /** Length of the coil that this strip makes. On the floor it draws itself together. */
  #length() {
    const { width } = this.#place;
    return (this.#off() / (2 * Math.PI * RADIUS * width)) * (PITCH + (LYING - PITCH) * this.#rolled) * width;
  }

  /** Height of the cut under the last finished turn, or of the knife, at a part of the width. */
  #edge(x: number) {
    const now = knife(this.turns);
    const band = this.#place.height / BANDS;
    return (now.turn - (x < now.x ? 0 : 1) + x) * band;
  }

  #hinge() {
    const { width, height, x, y } = this.#place;
    const now = knife(this.turns);
    const band = height / BANDS;
    const radius = RADIUS * width;
    const middle = y + Math.min(height, Math.max(0, (now.turn - 0.5 + now.x) * band));
    // Near the right edge the coil goes past it, so it is free of the phone when it turns behind.
    const past = Math.max(0, now.x - 0.8) / 0.2;
    if (!now.behind) return { x: x + now.x * width + past * radius * 2.2 - radius, y: middle, behind: false };
    const from = x + width + radius * 1.2;
    return { x: from + (x - radius * 1.1 - from) * now.behind, y: middle, behind: true };
  }

  #tick = (time: number) => {
    this.#frame = 0;
    const seconds = Math.min(0.05, Math.max(0.001, (time - this.#last) / 1000));
    this.#last = time;
    const before = this.turns;
    const place = this.#place;

    if (this.#loose && this.goal < TURNS) {
      // The end of the peel flies back to the phone before it is wound on.
      this.#back = Math.min(1, this.#back + seconds / 0.28);
      if (this.#back === 1) {
        this.#loose = false;
        this.turns = TURNS - 0.001;
      }
    } else {
      this.#back = 0;
      const way = this.goal - this.turns;
      const step = Math.sign(way) * Math.min(Math.abs(way), seconds * Math.min(this.#speed, 0.35 + Math.abs(way) * 5));
      this.turns += step;
      if (this.turns >= TURNS - 0.0001 && !this.#loose) {
        this.turns = TURNS;
        this.#loose = true;
        this.#rope.push(520, -520);
      }
    }

    this.#rolled += ((this.#loose && this.goal === TURNS ? 1 : 0) - this.#rolled) * Math.min(1, seconds * 4);

    const pins: Pin[] = [];
    const hinge = this.#hinge();
    if (!this.#loose) pins.push({ index: 0, x: hinge.x, y: hinge.y });
    else if (this.#back > 0) {
      const ease = 1 - (1 - this.#back) ** 3;
      pins.push({
        index: 0,
        x: this.#rope.x[0] + (hinge.x - this.#rope.x[0]) * ease,
        y: this.#rope.y[0] + (hinge.y - this.#rope.y[0]) * ease,
      });
    }
    if (this.#hold) pins.push(this.#hold);
    const wind = this.#loose && !this.#hold ? place.x + place.width + RADIUS * place.width * 1.3 : undefined;
    if (this.turns > 0) this.#rope.step(seconds, this.#length(), place.room, pins, wind);
    this.#sort(hinge.behind);
    this.draw();
    if (before !== this.turns) this.onTurns?.(this.turns / TURNS);

    const moves = this.goal !== this.turns || this.#hold !== undefined || this.#rope.speed > 14;
    this.#quiet = moves ? 0 : this.#quiet + 1;
    if (this.#shown && this.#quiet < 20) this.#frame = requestAnimationFrame(this.#tick);
  };

  /** A point changes between before and behind the phone only while it is beside the phone, so nothing jumps. */
  #sort(behind: boolean) {
    const { x, width } = this.#place;
    const radius = RADIUS * width;
    for (let i = 0; i < this.#rope.points; i++) {
      const at = this.#rope.x[i];
      const beside = at < x - radius * 0.8 || at > x + width + radius * 0.8;
      if (this.#loose) this.#behind[i] = false;
      else if (beside || this.#behind[i] === undefined) this.#behind[i] = behind;
    }
  }

  draw() {
    const strip = this.#strip;
    const context = this.#context;
    if (!strip) return;
    context.setTransform(1, 0, 0, 1, 0, 0);
    context.clearRect(0, 0, this.#canvas.width, this.#canvas.height);
    const slices = this.turns > 0.02 ? this.#slices() : [];
    if (slices.some((slice) => slice.behind)) {
      const { app, x, y, width, height } = this.#place;
      context.save();
      context.scale(this.#scale, this.#scale);
      context.beginPath();
      context.rect(0, 0, this.#canvas.width, this.#canvas.height);
      if (this.#loose) context.roundRect(app.x, app.y, app.width, app.height, app.radius);
      else context.roundRect(x, y, width, height, width * 0.15);
      context.clip("evenodd");
      this.#coil(slices, strip, true);
      context.restore();
    }
    this.#phone(strip);
    this.#coil(slices, strip, false);
  }

  /** What is left of the phone. */
  #phone(strip: Strip) {
    if (this.#loose) return;
    const context = this.#context;
    const { x, y, width, height } = this.#place;
    const band = height / BANDS;
    const now = knife(this.turns);
    const line = (part: number) => y + this.#edge(part);
    context.setTransform(this.#scale, 0, 0, this.#scale, 0, 0);
    context.save();
    context.beginPath();
    context.roundRect(x, y, width, height, width * 0.152);
    context.clip();
    context.beginPath();
    context.moveTo(x, line(0));
    if (now.x < 1) {
      context.lineTo(x + now.x * width, y + (now.turn + now.x) * band);
      context.lineTo(x + now.x * width, y + (now.turn - 1 + now.x) * band);
      context.lineTo(x + width, y + now.turn * band);
    } else context.lineTo(x + width, y + (now.turn + 1) * band);
    context.lineTo(x + width, y + height + 9);
    context.lineTo(x - 9, y + height + 9);
    context.lineTo(x - 9, line(0));
    context.save();
    context.clip();
    context.drawImage(strip.phone, x, y, width, height);
    context.restore();
    // The flesh in the cut.
    context.strokeStyle = this.inner;
    context.lineWidth = 5;
    if (this.turns > 0) context.stroke();
    context.restore();
  }

  inner = "#fff6f3";

  #slices(): Slice[] {
    const { width } = this.#place;
    const { points } = this.#rope;
    const [x, y] = this.#rope.smooth(this.#hold || this.#loose ? 2 : 3);
    const off = this.#off();
    this.#stiff = this.#loose ? 0 : Math.max(0, 26 - (26 * this.turns) / 2.5);
    const count = Math.max(8, Math.ceil(off / (width * 0.028)));
    const slices: Slice[] = [];
    let angle = 0;
    const step = off / count;
    for (let i = 0; i <= count; i++) {
      const part = i / count;
      const at = part * (points - 1);
      const index = Math.min(points - 2, Math.floor(at));
      const inside = at - index;
      const p = [Math.max(0, index - 1), index, index + 1, Math.min(points - 1, index + 2)];
      const px = curve(x[p[0]], x[p[1]], x[p[2]], x[p[3]], inside);
      const py = curve(y[p[0]], y[p[1]], y[p[2]], y[p[3]], inside);
      let tx = slope(x[p[0]], x[p[1]], x[p[2]], x[p[3]], inside);
      // A short peel has points so near to each other that their direction says nothing. It hangs down.
      let ty = slope(y[p[0]], y[p[1]], y[p[2]], y[p[3]], inside) + this.#stiff;
      const long = Math.hypot(tx, ty) || 1;
      tx /= long;
      ty /= long;
      // The oldest end curls most, as on a real peel.
      const radius = RADIUS * width * (1.06 - 0.34 * part);
      angle += i === 0 ? 0 : step / radius;
      const side = Math.cos(angle);
      const front = Math.sin(angle);
      slices.push({
        x: px + ty * radius * side + tx * TILT * radius * front,
        y: py - tx * radius * side + ty * TILT * radius * front,
        tx,
        ty,
        front,
        side,
        behind: this.#behind[index] ?? false,
      });
    }
    return slices;
  }

  #coil(slices: Slice[], strip: Strip, behind: boolean) {
    const { width, height } = this.#place;
    const { scale } = strip;
    const context = this.#context;
    const band = (height / BANDS) * NARROW;
    const off = this.#off();
    const piece = off / (slices.length - 1);
    const across = strip.outer.height;
    const zoom = this.#scale;
    // First the far side of each turn, which shows the flesh, then the near side.
    for (const near of [false, true]) {
      for (let i = slices.length - 2; i >= 0; i--) {
        const a = slices[i];
        const b = slices[i + 1];
        const front = (a.front + b.front) / 2;
        if (a.behind !== behind || front > 0 !== near) continue;
        const wx = (a.x - b.x) / piece;
        const wy = (a.y - b.y) / piece;
        const from = Math.max(0, (off - (i + 1) * piece) * scale);
        // A little wider than its place, so that no line shows between two slices.
        const wide = Math.min(piece * scale + 1.5, strip.outer.width - from);
        if (wide <= 0) continue;
        const tx = (a.tx + b.tx) / 2;
        const ty = (a.ty + b.ty) / 2;
        const h = band / across;
        context.setTransform(
          (zoom * wx) / scale,
          (zoom * wy) / scale,
          zoom * tx * h,
          zoom * ty * h,
          zoom * (b.x - (tx * band) / 2),
          zoom * (b.y - (ty * band) / 2),
        );
        const edge = 1 - Math.abs(front);
        context.globalAlpha = 1;
        context.drawImage(near ? strip.outer : strip.inner, from, 0, wide, across, 0, 0, wide, across);
        const shade = near ? 0.5 * edge ** 1.6 + (a.side > 0 ? 0.1 * a.side : 0) : 0.16 + 0.6 * edge ** 1.3;
        if (shade < 0.02) continue;
        context.globalAlpha = Math.min(1, shade);
        context.drawImage(near ? strip.outerShade : strip.innerShade, from, 0, wide, across, 0, 0, wide, across);
      }
    }
    context.globalAlpha = 1;
  }
}

/** A smooth line through b and c. */
const curve = (a: number, b: number, c: number, d: number, t: number) =>
  0.5 * (2 * b + (c - a) * t + (2 * a - 5 * b + 4 * c - d) * t * t + (3 * b - a - 3 * c + d) * t * t * t);
const slope = (a: number, b: number, c: number, d: number, t: number) =>
  0.5 * (c - a + 2 * (2 * a - 5 * b + 4 * c - d) * t + 3 * (3 * b - a - 3 * c + d) * t * t);
