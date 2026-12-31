/** The middle line of the coil: a chain of points that hangs, swings, falls and lies on the floor. */

const POINTS = 18;
/** Number of points below the knife that hang nearly straight down. */
const NECK = 6;
const STEP = 1 / 120;
const GRAVITY = 2600;
/** Fastest way up of a free coil, in pixels a second. A tight coil would jump over the whole page when it gets free. */
const HOP = 620;

export interface Room {
  floor: number;
  left: number;
  right: number;
  /** From here to the right the peel hides nothing when it lies on the floor. */
  free: number;
}

export interface Point {
  x: number;
  y: number;
  /** Place in the step before, which carries the speed. */
  oldX: number;
  oldY: number;
  /** Goes behind the phone. */
  behind: boolean;
}

export interface Pin {
  point: Point;
  x: number;
  y: number;
}

export interface Forces {
  /** Length of the coil. */
  length: number;
  room: Room;
  pins: Pin[];
  /** The coil rolls to the free part of the floor, so it does not stay before the app. */
  roll: boolean;
  /** The first points hang from the knife. */
  neck: boolean;
}

interface Link {
  a: Point;
  b: Point;
  apart: number;
  force: number;
  /** Keeps the points from coming too near, and lets them go away from each other. */
  push: boolean;
}

export class Rope {
  readonly points: Point[] = Array.from({ length: POINTS }, () => ({ x: 0, y: 0, oldX: 0, oldY: 0, behind: false }));
  readonly #links: Link[];
  #time = 0;
  /** Fastest point in pixels a second. */
  speed = 0;

  constructor() {
    const { points } = this;
    const links = (apart: number, force: number, push: boolean): Link[] =>
      points.flatMap((a, index) => {
        const b = points[index + apart];
        return b ? [{ a, b, apart, force, push }] : [];
      });
    // A coil has a stiffness: it does not fold onto itself.
    this.#links = [...links(1, 0.5, false), ...links(2, 0.3, true), ...links(4, 0.2, true), ...links(8, 0.1, true)];
  }

  /** Puts each point at rest. `part` goes from 0 at the knife to 1 at the end. */
  place(where: (part: number) => { x: number; y: number }) {
    for (const [index, point] of this.points.entries()) {
      const { x, y } = where(index / (POINTS - 1));
      Object.assign(point, { x, y, oldX: x, oldY: y });
    }
  }

  /** Pixels a second. */
  push(x: number, y: number) {
    for (const point of this.points) {
      point.oldX -= x * STEP;
      point.oldY -= y * STEP;
    }
  }

  /** The line without its small kinks, for drawing. Both ends stay where they are. */
  smooth(rounds: number): { x: number; y: number }[] {
    let line = this.points.map(({ x, y }) => ({ x, y }));
    for (let round = 0; round < rounds; round++) {
      line = line.map((point, index) => {
        const before = line[index - 1];
        const after = line[index + 1];
        if (!before || !after) return point;
        return { x: (before.x + 2 * point.x + after.x) / 4, y: (before.y + 2 * point.y + after.y) / 4 };
      });
    }
    return line;
  }

  step(seconds: number, forces: Forces) {
    // After a pause of the page it goes on slowly, not with one big jump.
    this.#time = Math.min(this.#time + seconds, STEP * 6);
    while (this.#time >= STEP) {
      this.#time -= STEP;
      this.#move(forces);
    }
  }

  #move({ length, room, pins, roll, neck }: Forces) {
    const leftmost = Math.min(...this.points.map(({ x }) => x));
    // It rolls as one piece, also with a part that lies free already.
    const wind = roll ? Math.min(1, Math.max(0, (room.free - leftmost) / 60)) * 2600 * STEP * STEP : 0;
    let fastest = 0;
    for (const point of this.points) {
      const lies = point.y >= room.floor - 0.5;
      const x = (point.x - point.oldX) * (lies ? (wind > 0 ? 0.96 : 0.86) : 0.988);
      const free = pins.length === 0 ? -HOP * STEP : Number.NEGATIVE_INFINITY;
      const y = Math.max(free, (point.y - point.oldY) * 0.988);
      point.oldX = point.x;
      point.oldY = point.y;
      point.x += x + wind;
      point.y += y + GRAVITY * STEP * STEP;
      fastest = Math.max(fastest, Math.abs(x) + (lies ? 0 : Math.abs(y)));
    }
    this.speed = fastest / STEP;
    const rest = length / (POINTS - 1);
    for (let round = 0; round < 10; round++) {
      for (const link of this.#links) join(link, rest);
      for (const { point, x, y } of pins) {
        point.x = x;
        point.y = y;
      }
      if (neck) this.#hang();
      for (const point of this.points) {
        point.y = Math.min(point.y, room.floor);
        point.x = Math.min(Math.max(point.x, room.left), room.right);
      }
    }
  }

  #hang() {
    let above: Point | undefined;
    for (const [index, point] of this.points.slice(0, NECK + 1).entries()) {
      if (above) {
        const x = point.x - above.x;
        const y = point.y - above.y;
        const long = Math.hypot(x, y);
        const most = (index / NECK) * 1.25;
        const angle = Math.atan2(x, y);
        if (Math.abs(angle) > most && long > 0.01) {
          point.x = above.x + Math.sin(Math.sign(angle) * most) * long;
          point.y = above.y + Math.cos(most) * long;
        }
      }
      above = point;
    }
  }
}

function join({ a, b, apart, force, push }: Link, rest: number) {
  const wanted = rest * apart * (push ? 0.92 : 1);
  if (push && wanted < 0.01) return;
  const x = b.x - a.x;
  const y = b.y - a.y;
  const now = Math.hypot(x, y) || 0.001;
  if (push && now >= wanted) return;
  const share = ((now - wanted) / now) * force;
  a.x += x * share;
  a.y += y * share;
  b.x -= x * share;
  b.y -= y * share;
}
