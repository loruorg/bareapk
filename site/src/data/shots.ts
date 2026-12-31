import type { ImageMetadata } from "astro";
import { apps } from "./compatibility";

const load = (files: Record<string, { default: ImageMetadata }>) =>
  new Map(Object.entries(files).map(([path, file]) => [path.replace(/^.*\/|\.webp$/g, ""), file.default]));

/** First screens of tested apps, taken from BareAPK. */
const wide = load(import.meta.glob("../assets/shots/desk/*.webp", { eager: true }));
const small = load(import.meta.glob("../assets/shots/wall/*.webp", { eager: true }));
const films = (files: Record<string, string>) =>
  new Map(Object.entries(files).map(([path, url]) => [path.replace(/^.*\/|\.\w+$/g, ""), url]));
const webm = films(
  import.meta.glob<string>("../assets/shots/loops/*.webm", { eager: true, query: "?url", import: "default" }),
);
const mp4 = films(
  import.meta.glob<string>("../assets/shots/loops/*.mp4", { eager: true, query: "?url", import: "default" }),
);
const icons = load(import.meta.glob("../assets/shots/icons/*.webp", { eager: true }));
const code = load(import.meta.glob("../assets/shots/code/*.webp", { eager: true }));

function found<T>(value: T | undefined, what: string): T {
  if (!value) throw new Error(`src/assets/shots has no ${what}`);
  return value;
}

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
  /** A recording of the app, for apps that move by themselves. */
  film: webm.has(id) ? { webm: found(webm.get(id), "webm"), mp4: found(mp4.get(id), `mp4 of ${id}`) } : undefined,
}));

export const wall = [...small].map(([id, picture]) => ({ id, name: name(id), picture }));

/** PriceGrab after its start and after each typed text. */
export const steps = [...code].sort().map(([, picture]) => picture);
