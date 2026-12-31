import type { AppPart, Part, Parts } from "./host/download.ts";

/** Where the files of the demo are. Each one has a hash in its name, so it never changes. */
export const FOLDER = import.meta.env.DEV ? "/demo/" : "https://demo.bareapk.com/";

/** The list that `scripts/demo-files.ts` writes. A page without it shows the recording. */
const lists = Object.values(import.meta.glob<Parts>("./parts.json", { eager: true, import: "default" }));
export const parts: Parts | undefined = lists[0];

export interface Offer {
  parts: Parts;
  app: AppPart;
  /** The license of the platform files and the sources of the classes in them. */
  papers: readonly Part[];
}

/** The pack with the app that the start page names. */
export function offer(id: string): Offer | undefined {
  if (!parts) return undefined;
  // For work on the page a test app is enough.
  const app = parts.apps.find(({ name }) => name.includes(id)) ?? (import.meta.env.DEV ? parts.apps[0] : undefined);
  if (!app) throw new Error(`src/demo/parts.json has no app ${id}`);
  if (import.meta.env.PROD && (!app.license || !parts.papers.length))
    throw new Error("src/demo/parts.json: an app or the platform has no license beside it");
  return { parts, app, papers: parts.papers };
}
