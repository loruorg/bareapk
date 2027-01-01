/**
 * A browser can end the process of a page in the middle of an app, for example when it needs the memory, and then it loads the
 * page again by itself. No code of the page runs at that moment. So a mark says that an app is there, and a page that finds
 * one when it begins knows what has happened. A visitor who leaves the page takes the mark away.
 */

export interface Cut {
  app: string;
  /** The visitor's own file, which the page no longer has. */
  isFile: boolean;
}

const NAME = "bareapk-demo";

/** Some browsers refuse the store to a page. Then the page cannot know, and that is all. */
function quietly<T>(work: () => T): T | undefined {
  try {
    return work();
  } catch {
    return undefined;
  }
}

export const markApp = (cut: Cut) => quietly(() => sessionStorage.setItem(NAME, JSON.stringify(cut)));

export const clearMark = () => quietly(() => sessionStorage.removeItem(NAME));

/** The app with which the page was ended, once. */
export function takeCut(): Cut | undefined {
  const text = quietly(() => sessionStorage.getItem(NAME));
  clearMark();
  if (!text) return undefined;
  const cut = quietly(() => JSON.parse(text) as Partial<Cut>);
  return typeof cut?.app === "string" ? { app: cut.app, isFile: cut.isFile === true } : undefined;
}
