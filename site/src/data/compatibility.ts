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
  `${count("used") === apps.length ? "All" : count("used")} of them pass a script that uses them from start to end.`;

const n = data.numbers;
export const numbers =
  `On a ${n.machine}, without a network, the median of these apps shows its first picture ${n.very_first_ms} ms after its ` +
  `very first start and ${n.later_ms} ms after later starts. While it is open it uses ${n.memory_mb} MB of memory, ` +
  `${n.own_mb} MB of them its own. ${n.many} sessions of one app use ${n.many_mb} MB together at rest.`;

export const systems = {
  linux: known<string>(data.systems.linux, "Linux"),
  windows: known<string>(data.systems.windows, "Windows"),
  macos: known<string>(data.systems.macos, "macOS"),
};
