export interface Size {
  readonly width: number;
  readonly height: number;
}

/**
 * Where the picture is in its canvas, in pixels of the page. It keeps its shape, also when an app holds the device in another way
 * than the canvas has room for.
 */
export function placeOf(
  canvas: HTMLCanvasElement,
  { width, height }: Size,
): { left: number; top: number; scale: number } {
  const [wide, high] = [canvas.clientWidth, canvas.clientHeight];
  const scale = Math.min(wide / width, high / height);
  return { left: (wide - width * scale) / 2, top: (high - height * scale) / 2, scale };
}
