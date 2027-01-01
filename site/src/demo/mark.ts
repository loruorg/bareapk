/**
 * A browser can end the process of a page in the middle of an app, for example when it needs the memory, and then it loads the
 * page again by itself. No code of the page runs at that moment. So a mark says that an app is there, and a page that finds
 * one when it begins knows what has happened. A visitor who leaves the page takes the mark away.
 *
 * A browser also copies the marks when a visitor opens the page a second time in a new tab. So each app holds a lock, which the
 * browser gives free only when its page is gone.
 */

export interface Cut {
  app: string;
  /** The visitor's own file, which the page no longer has. */
  isFile: boolean;
}

const NAME = "bareapk-demo";
/** Milliseconds until the lock counts as one of a living page. A browser can need a moment to clean up after a dead one. */
const PATIENCE = 2000;

/** Some browsers refuse the store or the locks to a page. Then the page cannot know, and that is all. */
function quietly<T>(work: () => T): T | undefined {
  try {
    return work();
  } catch {
    return undefined;
  }
}

let release = () => {};

export function markApp(cut: Cut): void {
  clearMark();
  const lock = `${NAME} ${Math.random().toString(36).slice(2)}`;
  quietly(() => sessionStorage.setItem(NAME, JSON.stringify({ ...cut, lock })));
  const over = new Promise<void>((done) => {
    release = done;
  });
  quietly(() => void navigator.locks.request(lock, () => over).catch(() => {}));
}

export function clearMark(): void {
  release();
  quietly(() => sessionStorage.removeItem(NAME));
}

/** The app with which this page was ended, once. */
export async function takeCut(): Promise<Cut | undefined> {
  const text = quietly(() => sessionStorage.getItem(NAME));
  clearMark();
  if (!text) return undefined;
  const cut = quietly(() => JSON.parse(text) as Partial<Cut & { lock: string }>);
  if (typeof cut?.app !== "string" || typeof cut.lock !== "string") return undefined;
  const { lock } = cut;
  const signal = AbortSignal.timeout(PATIENCE);
  const isGone = await quietly(() => navigator.locks.request(lock, { signal }, () => true).catch(() => false));
  return isGone ? { app: cut.app, isFile: cut.isFile === true } : undefined;
}
