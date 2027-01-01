/** Milliseconds until a picture counts as seen when the browser gives the page no frame, because it was hidden meanwhile. */
const HIDDEN = 100;

/** Calls when the browser is ready for the next picture, so that a worker has the speed of the page. */
export function whenSeen(next: () => void): void {
  // The timers of a hidden page are slow, and the app can wait for an answer of its next frame.
  if (document.hidden) {
    next();
    return;
  }
  const frame = requestAnimationFrame(() => {
    clearTimeout(timer);
    next();
  });
  const timer = setTimeout(() => {
    cancelAnimationFrame(frame);
    next();
  }, HIDDEN);
}
