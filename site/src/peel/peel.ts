import { type Place, paint, RADIUS, wind } from "./coil";
import { type Pin, type Point, type Room, Rope } from "./rope";
import { BANDS, type Colors, cut, knife, type Strip, TURNS } from "./strip";

/** The way that one turn of the hanging coil goes down, as a part of the width of the phone. */
const PITCH = 0.4;
/** The same for a peel that lies on a wide floor. */
const LYING = 0.27;
/** Fastest peeling in turns a second. */
const HURRY = 3.4;

/** A phone that is peeled in one strip, on a canvas over the bare app. */
export class Peel {
  /** Turns that are cut, from 0 to TURNS. */
  turns = 0;
  /** Where the knife goes. */
  goal = 0;
  onTurns: ((part: number) => void) | undefined;
  /** The computer does not keep up with the motion. */
  onSlow: (() => void) | undefined;
  /** Soft edges inside of the drawing cost time that a slow computer does not have. */
  smooth = true;

  readonly #canvas: HTMLCanvasElement;
  readonly #context: CanvasRenderingContext2D;
  readonly #rope = new Rope();
  #strip: Strip | undefined;
  #place: Place;
  #scale = 1;
  #loose = false;
  /** Way of the loose end back to the phone, from 0 to 1. */
  #back = 0;
  /** 0 for the hanging coil, 1 for the one on the floor. */
  #rolled = 0;
  #hold: Pin | undefined;
  #frame = 0;
  #last = 0;
  #quiet = 0;
  #shown = true;
  #speed = HURRY;
  /** Frames that came late, less those in time. */
  #late = 0;

  constructor(canvas: HTMLCanvasElement, place: Place) {
    const context = canvas.getContext("2d");
    if (!context) throw new Error("this browser gives no 2D canvas");
    this.#canvas = canvas;
    this.#context = context;
    this.#place = place;
  }

  /** The peel is off and free. */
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
    if (this.#loose && moved) return this.finish();
    if (!this.#loose && (moved || this.turns === 0)) this.#rope.place(() => this.#hinge());
    this.draw();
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
    const { room } = this.#place;
    // It falls from a slant, else it would stand on its end.
    this.#rope.place((part) => ({
      x: room.free + (room.right - room.free) * part,
      y: room.floor - 90 * (1 - part),
    }));
    for (const point of this.#rope.points) point.behind = false;
    for (let i = 0; i < 400; i++)
      this.#rope.step(1 / 120, { length: this.#length(), room, pins: [], roll: true, neck: false });
    this.draw();
    this.onTurns?.(1);
  }

  /** Puts the whole phone back at once. */
  restore() {
    this.turns = this.goal = 0;
    this.#loose = false;
    this.#rolled = 0;
    this.draw();
    this.onTurns?.(0);
  }

  /** A push from outside, such as the scrolling of the page. Pixels a second. */
  push(x: number, y: number) {
    if (this.turns === 0) return;
    this.#rope.push(x, y);
    this.wake();
  }

  /** Nothing is drawn while the canvas is out of the view. */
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
    if (this.turns > 0.3 && this.#nearest(x, y).distance < width * RADIUS * 1.5) return "peel";
    if (this.#loose || x < left || x > left + width || y < top || y > top + height) return undefined;
    return y - top > this.#edge((x - left) / width) ? "phone" : undefined;
  }

  grab(x: number, y: number) {
    const { point } = this.#nearest(x, y);
    if (point) this.#hold = { point, x, y };
    this.wake();
  }

  drag(x: number, y: number) {
    if (this.#hold) Object.assign(this.#hold, { x, y });
    this.wake();
  }

  release() {
    this.#hold = undefined;
    this.wake();
  }

  #nearest(x: number, y: number) {
    let point: Point | undefined;
    let distance = Number.POSITIVE_INFINITY;
    for (const other of this.#rope.points) {
      const now = Math.hypot(other.x - x, other.y - y);
      if (now < distance) {
        distance = now;
        point = other;
      }
    }
    return { point, distance };
  }

  /** Length of the strip that is off the phone. */
  #off() {
    const { turn, x } = knife(this.turns);
    return (turn + x) * this.#place.width;
  }

  /** Length of the coil that this strip makes. On the floor it draws itself together. */
  #length() {
    const { width, room } = this.#place;
    const turns = this.#off() / (2 * Math.PI * RADIUS * width);
    const lying = Math.min(LYING * width, Math.max(0.1 * width, (room.right - room.free) / Math.max(1, turns)));
    return turns * (PITCH * width + (lying - PITCH * width) * this.#rolled);
  }

  /** Height of the cut at a part of the width. */
  #edge(x: number) {
    const now = knife(this.turns);
    return ((now.turn - (x < now.x ? 0 : 1) + x) * this.#place.height) / BANDS;
  }

  /** Where the middle of the coil hangs. The strip leaves the phone there, still flat to the viewer. */
  #hinge() {
    const { width, height, x, y } = this.#place;
    const now = knife(this.turns);
    const outside = RADIUS * width * 1.25;
    const middle = y + Math.min(height, Math.max(0, ((now.turn - 0.5 + now.x) * height) / BANDS));
    if (!now.behind) {
      // It comes from behind on the left side, except in the first turn.
      const late = now.turn === 0 ? 0 : (1 - Math.min(1, now.x / 0.12)) ** 2;
      return { x: x + now.x * width - late * outside, y: middle, behind: false };
    }
    // First past the right edge, then back behind the phone. So the coil is never cut by the edge.
    if (now.behind < 0.35) return { x: x + width + (now.behind / 0.35) * outside, y: middle, behind: false };
    const way = (now.behind - 0.35) / 0.65;
    return { x: x + width + outside - way * (width + 2 * outside), y: middle, behind: true };
  }

  #tick = (time: number) => {
    this.#frame = 0;
    const seconds = Math.min(0.05, Math.max(0.001, (time - this.#last) / 1000));
    this.#last = time;
    const before = this.turns;
    this.#cut(seconds);
    const rest = this.#loose && this.goal === TURNS;
    this.#rolled += ((rest ? 1 : 0) - this.#rolled) * Math.min(1, seconds * 4);

    const hinge = this.#hinge();
    // Before the move, because a fast strip is beside the phone for one frame only.
    this.#sort(hinge.behind);
    if (this.turns > 0)
      this.#rope.step(seconds, {
        length: this.#length(),
        room: this.#walls(),
        pins: this.#pins(hinge),
        roll: rest && !this.#hold,
        neck: !this.#loose,
      });
    this.#sort(hinge.behind);
    this.draw();
    if (before !== this.turns) this.onTurns?.(this.turns / TURNS);

    const moves = this.goal !== this.turns || this.#hold !== undefined || this.#rope.speed > 14;
    this.#late = Math.max(0, this.#late + (seconds > 0.024 ? 1 : -0.5));
    if (this.#late > 8) {
      this.#late = 0;
      this.onSlow?.();
    }
    this.#quiet = moves ? 0 : this.#quiet + 1;
    if (this.#shown && this.#quiet < 20) this.#frame = requestAnimationFrame(this.#tick);
  };

  /** Moves the knife toward its goal. */
  #cut(seconds: number) {
    if (this.#loose && this.goal < TURNS) {
      // The end of the peel flies back to the phone before it is wound on.
      this.#back = Math.min(1, this.#back + seconds / 0.28);
      if (this.#back < 1) return;
      this.#loose = false;
      this.turns = TURNS - 0.001;
      return;
    }
    this.#back = 0;
    const way = this.goal - this.turns;
    this.turns += Math.sign(way) * Math.min(Math.abs(way), seconds * Math.min(this.#speed, 0.35 + Math.abs(way) * 5));
    if (this.turns < TURNS - 0.0001 || this.#loose) return;
    this.turns = TURNS;
    this.#loose = true;
    this.#rope.push(460, -120);
  }

  /** While the coil hangs on the phone it has room to go around it, also past the edge of a small screen. */
  #walls(): Room {
    const { room, x, width } = this.#place;
    if (this.#loose) return room;
    const around = RADIUS * width * 1.4;
    return { ...room, left: Math.min(room.left, x - around), right: Math.max(room.right, x + width + around) };
  }

  #pins(hinge: { x: number; y: number }): Pin[] {
    const pins = this.#hold ? [this.#hold] : [];
    const [first] = this.#rope.points;
    if (!first) return pins;
    if (!this.#loose) return [{ point: first, x: hinge.x, y: hinge.y }, ...pins];
    if (this.#back === 0) return pins;
    const ease = 1 - (1 - this.#back) ** 3;
    return [
      { point: first, x: first.x + (hinge.x - first.x) * ease, y: first.y + (hinge.y - first.y) * ease },
      ...pins,
    ];
  }

  /** A point changes between before and behind the phone only while it is beside the phone, so nothing jumps. */
  #sort(behind: boolean) {
    const { x, width } = this.#place;
    const reach = RADIUS * width * 0.8;
    for (const point of this.#rope.points) {
      if (this.#loose) point.behind = false;
      else if (point.x < x - reach || point.x > x + width + reach) point.behind = behind;
    }
  }

  draw() {
    const strip = this.#strip;
    if (!strip) return;
    const context = this.#context;
    const place = this.#place;
    context.setTransform(1, 0, 0, 1, 0, 0);
    context.clearRect(0, 0, this.#canvas.width, this.#canvas.height);
    context.imageSmoothingEnabled = this.smooth;
    const loose = this.#loose;
    const off = this.#off();
    const smooth = this.#rope.smooth(loose ? 2 : 3);
    const line = this.#rope.points.map(({ behind }, index) => ({ x: 0, y: 0, ...smooth[index], behind }));
    const slices = this.turns > 0.12 ? wind(line, place, off, this.turns, loose) : [];
    const view = { place, off, loose, zoom: this.#scale };
    if (slices.some(({ behind }) => behind)) {
      const { x, y, width, height } = place;
      context.save();
      context.scale(this.#scale, this.#scale);
      context.beginPath();
      context.rect(0, 0, this.#canvas.width, this.#canvas.height);
      context.roundRect(x, y, width, height, width * CORNER);
      context.clip("evenodd");
      paint(context, slices, strip, { ...view, behind: true });
      context.restore();
    }
    if (!loose) this.#phone(strip);
    paint(context, slices, strip, { ...view, behind: false });
  }

  /** What is left of the phone. */
  #phone(strip: Strip) {
    const context = this.#context;
    const { x, y, width, height } = this.#place;
    const band = height / BANDS;
    const now = knife(this.turns);
    context.setTransform(this.#scale, 0, 0, this.#scale, 0, 0);
    context.save();
    context.beginPath();
    context.roundRect(x, y, width, height, width * CORNER);
    context.clip();
    const at = now.x * width;
    context.beginPath();
    context.moveTo(x, y + this.#edge(0));
    if (now.x < 1) {
      context.lineTo(x + at, y + (now.turn + now.x) * band);
      context.lineTo(x + at, y + (now.turn - 1 + now.x) * band);
      context.lineTo(x + width, y + now.turn * band);
    } else context.lineTo(x + width, y + (now.turn + 1) * band);
    context.lineTo(x + width, y + height);
    context.lineTo(x, y + height);
    context.save();
    context.clip();
    context.drawImage(strip.phone, x, y, width, height);
    context.restore();
    // The flesh in the cut, but not at the knife, where the strip is still one piece with the phone.
    context.strokeStyle = strip.flesh;
    context.lineWidth = 5;
    context.beginPath();
    if (now.x > 0) {
      context.moveTo(x, y + now.turn * band);
      context.lineTo(x + at, y + (now.turn + now.x) * band);
    }
    if (now.turn > 0 && now.x < 1) {
      context.moveTo(x + at, y + (now.turn - 1 + now.x) * band);
      context.lineTo(x + width, y + now.turn * band);
    }
    if (this.turns > 0) context.stroke();
    context.restore();
  }
}

/** Radius of the corners of the phone, as a part of its width. */
const CORNER = 42 / 328;
