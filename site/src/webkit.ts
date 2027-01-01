/** Safari, and each browser on an iPhone. */
export const isWebKit = (): boolean => navigator.vendor.startsWith("Apple");

/**
 * The context of a canvas that the page draws on. Safari 27 can wait 15 seconds for the first answer about one on the graphics
 * card, and the whole page stands still then. One for reading is in the memory of the page, and it has no such wait.
 */
export function contextOf(canvas: HTMLCanvasElement): CanvasRenderingContext2D {
  const context = canvas.getContext("2d", isWebKit() ? { willReadFrequently: true } : undefined);
  if (!context) throw new Error("this browser gives no 2D canvas");
  return context;
}
