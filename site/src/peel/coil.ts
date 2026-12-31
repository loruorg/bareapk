import type { Room } from "./rope";
import { BANDS, type Strip } from "./strip";

/** Radius of the coil, as a part of the width of the phone. */
export const RADIUS = 0.19;
/** How far the viewer looks into the coil from above. */
const TILT = 0.3;
/** Width of the strip in the coil, as a part of its width on the phone. It bends and looks narrower. */
const NARROW = 0.9;
/** Length of one slice of the strip, as a part of the width of the phone. */
const SLICE = 0.02;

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

export interface Line {
  x: number;
  y: number;
  behind: boolean;
}

/** One place on the strip, from the knife to the old end. */
interface Slice {
  x: number;
  y: number;
  /** Direction across the strip, which is down along the coil. */
  tx: number;
  ty: number;
  /** 1 toward the viewer, -1 away. */
  front: number;
  side: number;
  behind: boolean;
}

/** Winds the strip around the line. `off` is its length, `turns` the turns that are cut. */
export function wind(line: Line[], place: Place, off: number, turns: number, loose: boolean): Slice[] {
  const { width, height } = place;
  const count = Math.max(8, Math.ceil(off / (width * SLICE)));
  const step = off / count;
  /** 1 at the knife, where the strip is still flat, and 0 where it hangs free. */
  const flatAt = (way: number) => (loose ? 0 : Math.max(0, 1 - way / (width * 0.5)) ** 2);
  // A short peel has points so near to each other that their direction says nothing. It hangs down.
  const stiff = loose ? 0 : Math.max(0, 26 - (26 * turns) / 2.5);

  const middle = Array.from({ length: count + 1 }, (_, i) => {
    const flat = flatAt(i * step);
    const { x, y, dx, dy, behind } = along(line, i / count);
    const long = Math.hypot(dx, dy + stiff) || 1;
    // Near the knife the strip keeps the direction that it has on the phone.
    return { x, y, behind, flat, tx: (dx / long) * (1 - flat), ty: ((dy + stiff) / long) * (1 - flat) + flat };
  });
  // A strip cannot turn at once. Without this it opens like a fan where the coil bends.
  const across = blur(
    middle.map(({ tx, ty }) => ({ x: tx, y: ty })),
    12,
  );

  // The first slice is flat to the viewer, as the skin that is still on the phone.
  let angle = Math.PI / 2;
  const slant = height / BANDS / width;
  return middle.map(({ x, y, behind, flat }, i) => {
    const direction = across[i] ?? { x: 0, y: 1 };
    const long = Math.hypot(direction.x, direction.y) || 1;
    const tx = direction.x / long;
    const ty = direction.y / long;
    // The oldest end curls most, as on a real peel.
    const radius = RADIUS * width * (1.06 - (0.34 * i) / count);
    if (i > 0) angle += step / radius;
    const side = Math.cos(angle);
    const front = Math.sin(angle);
    const lean = TILT * radius * (front - flat);
    return {
      x: x + ty * radius * side + tx * lean,
      y: y - tx * radius * side + ty * lean - slant * i * step * flat,
      tx,
      ty,
      front,
      side,
      behind,
    };
  });
}

/** Draws the slices that are before or behind the phone. */
export function paint(
  context: CanvasRenderingContext2D,
  slices: Slice[],
  strip: Strip,
  { place, off, loose, zoom, behind }: { place: Place; off: number; loose: boolean; zoom: number; behind: boolean },
) {
  const { width, height } = place;
  const { scale } = strip;
  const across = strip.outer.height;
  const piece = off / (slices.length - 1);
  // From the old end to the knife, so that a newer turn lies on an older one.
  const pairs = slices
    .flatMap((a, index) => {
      const b = slices[index + 1];
      return b && a.behind === behind ? [{ a, b, way: index * piece }] : [];
    })
    .reverse();

  // First the far side of each turn, which shows the flesh, then the near side.
  for (const near of [false, true]) {
    const skin = near ? strip.outer : strip.inner;
    const shadow = near ? strip.outerShade : strip.innerShade;
    context.fillStyle = near ? strip.shade : strip.juice;
    for (const { a, b, way } of pairs) {
      if (a.front + b.front > 0 !== near) continue;
      const free = loose ? 1 : Math.min(1, way / (width * 0.5));
      const band = (height / BANDS) * (1 - (1 - NARROW) * free);
      const high = band / across;
      // Where the strip turns, one flat slice would show steps at its edges. So it is cut into thinner ones.
      const turn = Math.abs(a.tx * b.ty - a.ty * b.tx) * band * 0.5 * zoom;
      const parts = Math.min(10, Math.max(1, Math.ceil(turn / 1.3)));
      const thin = piece / parts;
      const wx = (a.x - b.x) / piece;
      const wy = (a.y - b.y) / piece;
      for (let k = parts - 1; k >= 0; k--) {
        const to = (k + 1) / parts;
        const middle = (k + 0.5) / parts;
        const tx = a.tx + (b.tx - a.tx) * middle;
        const ty = a.ty + (b.ty - a.ty) * middle;
        const from = Math.max(0, (off - way - (k + 1) * thin) * scale);
        // Wider than its place by a pixel of the screen, so that no line shows between two slices.
        const seen = Math.max(0.1, Math.abs(wx * ty - wy * tx));
        const wide = Math.min(thin * scale + 1.6 / seen, skin.width - from);
        if (wide <= 0) continue;
        context.setTransform(
          (zoom * wx) / scale,
          (zoom * wy) / scale,
          zoom * tx * high,
          zoom * ty * high,
          zoom * (a.x + (b.x - a.x) * to - (tx * band) / 2),
          zoom * (a.y + (b.y - a.y) * to - (ty * band) / 2),
        );
        context.globalAlpha = 1;
        context.drawImage(skin, from, 0, wide, across, 0, 0, wide, across);
        const edge = 1 - Math.abs(a.front + (b.front - a.front) * middle);
        const side = a.side + (b.side - a.side) * middle;
        const shade = near ? 0.5 * edge ** 1.6 + Math.max(0, 0.1 * side) : 0.16 + 0.6 * edge ** 1.3;
        if (shade < 0.02) continue;
        context.globalAlpha = Math.min(1, shade);
        // Only the wedges at both ends have an edge inside of the band. Everywhere else a plain rectangle is enough.
        if (from > width * scale && from + wide < skin.width - width * scale) context.fillRect(0, 0, wide, across);
        else context.drawImage(shadow, from, 0, wide, across, 0, 0, wide, across);
      }
    }
  }
  context.globalAlpha = 1;
}

/** Place and direction on a smooth line through the points, at a part of its length. */
function along(line: Line[], part: number) {
  const at = part * (line.length - 1);
  const index = Math.min(line.length - 2, Math.floor(at));
  const t = at - index;
  const none = { x: 0, y: 0, behind: false };
  const b = line[index] ?? none;
  const c = line[index + 1] ?? b;
  const a = line[index - 1] ?? b;
  const d = line[index + 2] ?? c;
  const on = (p: number, q: number, r: number, s: number) =>
    0.5 * (2 * q + (r - p) * t + (2 * p - 5 * q + 4 * r - s) * t * t + (3 * q - p - 3 * r + s) * t * t * t);
  const slope = (p: number, q: number, r: number, s: number) =>
    0.5 * (r - p + 2 * (2 * p - 5 * q + 4 * r - s) * t + 3 * (3 * q - p - 3 * r + s) * t * t);
  return {
    x: on(a.x, b.x, c.x, d.x),
    y: on(a.y, b.y, c.y, d.y),
    dx: slope(a.x, b.x, c.x, d.x),
    dy: slope(a.y, b.y, c.y, d.y),
    behind: b.behind,
  };
}

/** The mean of each value and its neighbors, `reach` on both sides. The window gets smaller at the ends. */
function blur(line: { x: number; y: number }[], reach: number) {
  const last = line.length - 1;
  const sums = [{ x: 0, y: 0 }];
  for (const { x, y } of line) {
    const before = sums.at(-1) ?? { x: 0, y: 0 };
    sums.push({ x: before.x + x, y: before.y + y });
  }
  return line.map((point, i) => {
    const wide = Math.min(reach, i, last - i);
    const from = sums[i - wide];
    const to = sums[i + wide + 1];
    if (!from || !to) return point;
    return { x: (to.x - from.x) / (2 * wide + 1), y: (to.y - from.y) / (2 * wide + 1) };
  });
}
