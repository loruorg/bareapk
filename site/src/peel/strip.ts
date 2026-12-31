/** Shape of the peel on the phone: bands that go down by one band height on the way from the left to the right edge. */

export const BANDS = 6;
/** The first and the last turn are wedges, so one more turn than bands. */
export const TURNS = BANDS + 1;
/** Part of a turn in which the knife is on the front. In the rest it goes back behind the phone. */
const FRONT = 0.78;

export interface Knife {
  /** Number of the band that is cut, from 0. */
  turn: number;
  /** Place on the front, from 0 at the left edge to 1 at the right edge. */
  x: number;
  /** Way behind the phone, from 0 at the right edge to 1 at the left edge. 0 on the front. */
  behind: number;
}

export function knife(turns: number): Knife {
  const turn = Math.min(TURNS - 1, Math.floor(turns));
  const part = turns - turn;
  return part < FRONT ? { turn, x: part / FRONT, behind: 0 } : { turn, x: 1, behind: (part - FRONT) / (1 - FRONT) };
}

export interface Colors {
  body: string;
  screen: string;
  a: string;
  b: string;
  c: string;
  glyph: string;
  inner: string;
  /** Shade of the inner side. */
  juice: string;
  /** Shade of the outer side. */
  shade: string;
}

export interface Strip {
  /** The phone in one piece. */
  phone: HTMLCanvasElement;
  outer: HTMLCanvasElement;
  inner: HTMLCanvasElement;
  outerShade: HTMLCanvasElement;
  innerShade: HTMLCanvasElement;
  /** Color of the cut. */
  flesh: string;
  /** Colors of the two shades. */
  shade: string;
  juice: string;
  /** Pixels of these pictures for one CSS pixel. */
  scale: number;
}

const make = (width: number, height: number) => {
  const canvas = document.createElement("canvas");
  canvas.width = Math.ceil(width);
  canvas.height = Math.ceil(height);
  const context = canvas.getContext("2d");
  if (!context) throw new Error("this browser gives no 2D canvas");
  return { canvas, context };
};

async function picture(skin: SVGSVGElement, colors: Colors, width: number, height: number): Promise<HTMLImageElement> {
  const copy = skin.cloneNode(true) as SVGSVGElement;
  copy.setAttribute("xmlns", "http://www.w3.org/2000/svg");
  copy.setAttribute("width", String(width));
  copy.setAttribute("height", String(height));
  const { body, screen, a, b, c, glyph } = colors;
  for (const [name, value] of Object.entries({ body, screen, a, b, c, glyph }))
    copy.style.setProperty(`--${name}`, value);
  const image = new Image();
  image.src = `data:image/svg+xml,${encodeURIComponent(new XMLSerializer().serializeToString(copy))}`;
  await image.decode();
  return image;
}

/** Cuts the phone into one strip, straightened and lying from left to right. */
export async function cut(
  skin: SVGSVGElement,
  colors: Colors,
  width: number,
  height: number,
  scale: number,
): Promise<Strip> {
  const image = await picture(skin, colors, width * scale, height * scale);
  const phone = make(width * scale, height * scale);
  phone.context.drawImage(image, 0, 0, phone.canvas.width, phone.canvas.height);

  const band = height / BANDS;
  const outer = make(width * TURNS * scale, band * scale);
  for (let turn = 0; turn < TURNS; turn++) {
    outer.context.save();
    outer.context.beginPath();
    outer.context.rect(turn * width * scale, 0, width * scale, outer.canvas.height);
    outer.context.clip();
    // The band starts at (turn - 1) * band on the left edge and is one band lower on the right edge.
    outer.context.setTransform(1, -band / width, 0, 1, turn * width * scale, -(turn - 1) * band * scale);
    outer.context.drawImage(phone.canvas, 0, 0);
    outer.context.restore();
  }
  const flat = (color: string) => {
    const layer = make(outer.canvas.width, outer.canvas.height);
    layer.context.drawImage(outer.canvas, 0, 0);
    layer.context.globalCompositeOperation = "source-in";
    layer.context.fillStyle = color;
    layer.context.fillRect(0, 0, layer.canvas.width, layer.canvas.height);
    return layer.canvas;
  };
  const inner = flat(colors.inner);
  const outerShade = flat(colors.shade);
  const innerShade = flat(colors.juice);
  // Each turn lies under the one above it: a soft shadow at its upper edge, and the flesh at the lower cut.
  const shadow = outer.context.createLinearGradient(0, 0, 0, outer.canvas.height * 0.3);
  shadow.addColorStop(0, "#000");
  shadow.addColorStop(1, "#0000");
  outer.context.globalCompositeOperation = "source-over";
  const soft = make(outer.canvas.width, outer.canvas.height);
  soft.context.fillStyle = shadow;
  soft.context.fillRect(0, 0, soft.canvas.width, soft.canvas.height);
  soft.context.globalCompositeOperation = "source-in";
  soft.context.drawImage(outerShade, 0, 0);
  outer.context.globalAlpha = 0.42;
  outer.context.drawImage(soft.canvas, 0, 0);
  outer.context.globalAlpha = 1;
  outer.context.globalCompositeOperation = "source-atop";
  outer.context.fillStyle = colors.juice;
  outer.context.fillRect(0, outer.canvas.height - 1.8 * scale, outer.canvas.width, 1.8 * scale);
  return {
    phone: phone.canvas,
    outer: outer.canvas,
    inner,
    outerShade,
    innerShade,
    flesh: colors.inner,
    shade: colors.shade,
    juice: colors.juice,
    scale,
  };
}
