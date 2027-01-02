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
export const cubeFilm = film("cube", "7e72c9580d09", "60b04d793001");
export const browserFilm = film("chromium", "3d8b7cb8a405", "bdf18c5b318e");
/** Apps that move by themselves. */
const films = new Map([
  ["com.sidhant.pipes", film("com.sidhant.pipes", "b9ea2bd2ce73", "9c420baa38cf")],
  ["com.dozingcatsoftware.dodge", film("com.dozingcatsoftware.dodge", "07236b158a72", "67f674b30f34")],
  [
    "org.secuso.privacyfriendlycircuittraining",
    film("org.secuso.privacyfriendlycircuittraining", "b9c5c2c3fbc0", "a19733c6b3ef"),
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
