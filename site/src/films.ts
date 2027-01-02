/**
 * The recordings of the page. While an app runs in the page they have no source, so that the browser keeps no decoder and no memory
 * for them. Each one shows its picture then.
 */

const kept = new Map<HTMLVideoElement, Node[]>();

/** Tells whoever plays recordings that they can play again, or no longer. */
export const FILMS = "films";

export const filmsRest = (): boolean => kept.size > 0;

export function restFilms(rests: boolean): void {
  if (rests === filmsRest()) return;
  if (rests) {
    for (const video of document.querySelectorAll("video")) {
      kept.set(video, [...video.childNodes]);
      video.pause();
      video.replaceChildren();
      video.load();
    }
  } else {
    for (const [video, sources] of kept) {
      video.replaceChildren(...sources);
      video.load();
    }
    kept.clear();
  }
  document.dispatchEvent(new Event(FILMS));
}

/**
 * Plays the recordings in `place` while somebody can see it, and `button` stops them. `plays` leaves some of them out. The result looks
 * at all of this again.
 */
export function player(place: Element, button: HTMLButtonElement, plays = (_: HTMLVideoElement) => true): () => void {
  const videos = [...place.querySelectorAll("video")];
  const what = videos.length === 1 ? "the recording" : "the recordings";
  let wants = !matchMedia("(prefers-reduced-motion: reduce)").matches;
  let near = false;
  const look = () => {
    for (const video of videos)
      if (wants && near && plays(video)) video.play().catch(() => {});
      else video.pause();
    button.textContent = `${wants ? "Pause" : "Play"} ${what}`;
    // It keeps its place, so that nothing below it moves.
    button.style.visibility = filmsRest() ? "hidden" : "";
  };
  button.addEventListener("click", () => {
    wants = !wants;
    look();
  });
  new IntersectionObserver(([entry]) => {
    near = entry?.isIntersecting ?? true;
    look();
  }).observe(place);
  document.addEventListener(FILMS, look);
  return look;
}
