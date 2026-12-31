/** The middle line of the coil: a chain of points that hangs, swings, falls and lies on the floor. */

const POINTS = 18;
const STEP = 1 / 120;
const GRAVITY = 2600;

export interface Room {
  floor: number;
  left: number;
  right: number;
}

export interface Pin {
  index: number;
  x: number;
  y: number;
}

export class Rope {
  readonly x = new Float64Array(POINTS);
  readonly y = new Float64Array(POINTS);
  readonly #oldX = new Float64Array(POINTS);
  readonly #oldY = new Float64Array(POINTS);
  #rest = 0;
  #time = 0;
  /** Fastest point in pixels a second. */
  speed = 0;

  get points() {
    return POINTS;
  }

  place(x: number, y: number) {
    this.x.fill(x);
    this.y.fill(y);
    this.#oldX.fill(x);
    this.#oldY.fill(y);
  }

  /** The line without its small kinks, for drawing. Both ends stay where they are. */
  smooth(rounds: number): [Float64Array, Float64Array] {
    const ease = (line: Float64Array) => {
      let now = line;
      for (let round = 0; round < rounds; round++) {
        const before = now;
        now = before.map((value, i) =>
          i === 0 || i === POINTS - 1 ? value : (before[i - 1] + 2 * value + before[i + 1]) / 4,
        );
      }
      return now;
    };
    return [ease(this.x), ease(this.y)];
  }

  push(x: number, y: number) {
    for (let i = 0; i < POINTS; i++) {
      this.#oldX[i] -= x * STEP;
      this.#oldY[i] -= y * STEP;
    }
  }

  /**
   * Moves on by `seconds`. `length` is the length of the coil, `pins` are held in place. Points on the left of `free`
   * roll to the right, so the coil does not stay before the app.
   */
  step(seconds: number, length: number, room: Room, pins: Pin[], free = Number.NEGATIVE_INFINITY) {
    this.#rest = length / (POINTS - 1);
    this.#time = Math.min(this.#time + seconds, STEP * 6);
    while (this.#time >= STEP) {
      this.#time -= STEP;
      this.#move(room, pins, free);
    }
  }

  #move(room: Room, pins: Pin[], free: number) {
    const { x, y } = this;
    let fastest = 0;
    let leftmost = Number.POSITIVE_INFINITY;
    for (const at of x) leftmost = Math.min(leftmost, at);
    // It rolls as one piece, also with a part that lies free already.
    const roll = Math.min(1, Math.max(0, (free - leftmost) / 60)) * 2600 * STEP * STEP;
    for (let i = 0; i < POINTS; i++) {
      const lies = y[i] >= room.floor - 0.5;
      const vx = (x[i] - this.#oldX[i]) * (lies ? (roll > 0 ? 0.96 : 0.86) : 0.988);
      const vy = (y[i] - this.#oldY[i]) * 0.988;
      this.#oldX[i] = x[i];
      this.#oldY[i] = y[i];
      x[i] += vx + roll;
      y[i] += vy + GRAVITY * STEP * STEP;
      fastest = Math.max(fastest, Math.abs(vx) + (lies ? 0 : Math.abs(vy)));
    }
    this.speed = fastest / STEP;
    for (let round = 0; round < 10; round++) {
      this.#join(1, 0.5, false);
      // A coil has a stiffness: it does not fold onto itself.
      this.#join(2, 0.3, true);
      this.#join(4, 0.2, true);
      this.#join(8, 0.1, true);
      for (const pin of pins) {
        x[pin.index] = pin.x;
        y[pin.index] = pin.y;
      }
      for (let i = 0; i < POINTS; i++) {
        y[i] = Math.min(y[i], room.floor);
        x[i] = Math.min(Math.max(x[i], room.left), room.right);
      }
    }
  }

  /** Keeps points that are `apart` numbers from each other at their distance, or only from coming too near. */
  #join(apart: number, force: number, onlyPush: boolean) {
    const { x, y } = this;
    const wanted = this.#rest * apart * (onlyPush ? 0.92 : 1);
    if (wanted < 0.01) return;
    for (let i = 0; i + apart < POINTS; i++) {
      const dx = x[i + apart] - x[i];
      const dy = y[i + apart] - y[i];
      const now = Math.hypot(dx, dy) || 0.001;
      if (onlyPush && now >= wanted) continue;
      const share = ((now - wanted) / now) * force;
      x[i] += dx * share;
      y[i] += dy * share;
      x[i + apart] -= dx * share;
      y[i + apart] -= dy * share;
    }
  }
}
