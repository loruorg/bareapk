import type { ImageMetadata } from "astro";
import { apps } from "./compatibility";

const load = (files: Record<string, { default: ImageMetadata }>) =>
  new Map(Object.entries(files).map(([path, file]) => [path.replace(/^.*\/|\.webp$/g, ""), file.default]));

/** First screens of tested apps, taken from BareAPK. */
const wide = load(import.meta.glob("../assets/shots/desk/*.webp", { eager: true }));
const small = load(import.meta.glob("../assets/shots/wall/*.webp", { eager: true }));
const icons = load(import.meta.glob("../assets/shots/icons/*.webp", { eager: true }));
const code = load(import.meta.glob("../assets/shots/code/*.webp", { eager: true }));

function found<T>(value: T | undefined, what: string): T {
  if (!value) throw new Error(`src/assets/shots has no ${what}`);
  return value;
}

/**
 * Recordings are beside the files of the demo: Safari asks for parts of a film, and the server of the page sends only whole
 * files. The name has a hash of the bytes, so it never changes.
 */
const film = (name: string, av1: string, h264: string) => ({
  webm: `https://demo.bareapk.com/films/${name}.${av1}.webm`,
  mp4: `https://demo.bareapk.com/films/${name}.${h264}.mp4`,
});
export const cubeFilm = film("cube", "75c21a5d60be", "5dfe4f52d63f");
export const browserFilm = film("chromium", "7b2921b23d97", "111606ac9896");
/** Apps that move by themselves. */
const films = new Map([
  ["com.sidhant.pipes", film("com.sidhant.pipes", "c4dfa12bb220", "37a3aeebd4a2")],
  ["com.dozingcatsoftware.dodge", film("com.dozingcatsoftware.dodge", "4d1757257e57", "77ab6d661607")],
  [
    "org.secuso.privacyfriendlycircuittraining",
    film("org.secuso.privacyfriendlycircuittraining", "b2029ebad1e7", "9ac4bc439533"),
  ],
]);

const name = (id: string) => found(apps.find((app) => app.id === id)?.name, `tested app ${id}`);
export const icon = (id: string) => found(icons.get(id), `icon of ${id}`);

export const desk = [
  "com.sidhant.pipes",
  "io.github.ukpratik.seniorpath",
  "com.paddlesandbugs.dahdidahdit",
  "com.dozingcatsoftware.dodge",
  "com.geecee.escapelauncher",
  "com.arsvechkarev.vault",
  "in.codelif.jportal.android",
  "com.bri1.soundbored2",
  "org.secuso.privacyfriendlycircuittraining",
  "dev.corruptedark.openchaoschess",
].map((id) => ({
  id,
  name: name(id),
  icon: icon(id),
  picture: found(wide.get(id), `picture of ${id}`),
  film: films.get(id),
}));

export const wall = [...small].map(([id, picture]) => ({ id, name: name(id), picture }));

/** PriceGrab after its start and after each typed text. */
export const steps = [...code].sort().map(([, picture]) => picture);
