import data from "./apps.json";

/** Results of the test run, one entry for each app. */
const rows: {
  name: string;
  package: string;
  version: string;
  starts: boolean | null;
  used: boolean | "none" | null;
}[] = data.apps as never;

/** A value of the test run of a release. The build stops while one is missing. */
function known<T>(value: T | null, what: string): T {
  if (value !== null) return value;
  if (import.meta.env.PROD) throw new Error(`src/data/apps.json has no value for ${what}`);
  return "?" as T;
}

export const apps = rows.map(({ name, package: id, version, starts, used }) => ({
  name,
  id,
  version,
  starts: known<boolean>(starts, `the start of ${name}`),
  /** "none" when nobody has written a script. */
  used: known<boolean | "none">(used, `the script of ${name}`),
}));

const count = (value: "starts" | "used") => apps.filter((app) => app[value] === true).length;

export const summary =
  `${count("starts")} of ${apps.length} apps from F-Droid start and show their first screen. ` +
  `${count("used")} of them pass a script that uses them from start to end.`;

const { first_ms, very_first_ms, memory_mb } = data.numbers;
export const numbers =
  `Median of the ${apps.length} apps on a Ryzen 9 8945HX with Linux: ` +
  `${known<number>(first_ms as number | null, "the first picture")} ms to the first picture for an app that was opened before, ` +
  `${known<number>(very_first_ms as number | null, "the very first start")} ms for the very first start, and ` +
  `${known<number>(memory_mb as number | null, "the memory")} MB of memory at rest.`;

export const systems = {
  linux: known<string>(data.systems.linux, "Linux"),
  windows: known<string>(data.systems.windows, "Windows"),
  macos: known<string>(data.systems.macos, "macOS"),
};
