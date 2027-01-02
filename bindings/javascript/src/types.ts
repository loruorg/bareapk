/** A rectangle in pixels of the screen. */
export interface Bounds {
  left: number;
  top: number;
  right: number;
  bottom: number;
}

/** A view on the screen. */
export interface View {
  class: string;
  bounds: Bounds;
  id?: string;
  text?: string;
  hint?: string;
  description?: string;
  clickable: boolean;
  focusable: boolean;
  focused: boolean;
  enabled: boolean;
  checkable: boolean;
  checked: boolean;
  selected: boolean;
  scrollable: boolean;
  editable: boolean;
  password: boolean;
  children?: View[];
}

/** State of an app. */
export interface Info {
  package: string;
  label: string;
  versionName: string;
  versionCode: number;
  activity: string | null;
  width: number;
  height: number;
  density: number;
  orientation: "portrait" | "landscape" | "reverse_portrait" | "reverse_landscape";
  paused: boolean;
  abi: string | null;
  apiLevel: number;
  /** Address for `adb connect`, if the app was started with `adbPort`. */
  adb: string | null;
  /** The app began with the start image of the platform, which makes its start faster. */
  startImage: boolean;
  /** The app got its classes from the image that an earlier start of it left. */
  appImage: boolean;
  /** The servers of the app that others reach now. */
  openPorts: OpenPort[];
  /** The app wants no pictures of what is on its screen now. */
  isSecure: boolean;
}

/** A server of an app. It has another port on the computer when a program had that of the app already. */
export interface OpenPort {
  app: number;
  computer: number;
}

/** What an app uses. */
export interface Stats {
  memoryBytes: number;
  residentBytes: number;
  javaHeapBytes: number;
  cpuMs: number;
  uptimeMs: number;
  frames: number;
  jankyFrames: number;
  threads: number;
  /** How often the sound broke off and went on, because the app or this computer was late. */
  soundGaps: number;
}

/** A notification of an app. */
export interface Notification {
  id: number;
  tag: string | null;
  channel: string | null;
  title: string;
  text: string;
  /** Labels of its buttons. */
  actions: string[];
  /** It stays until the app removes it. */
  ongoing: boolean;
}

/** Something that an app offers to open from outside. */
export interface Shortcut {
  id: string;
  label: string;
  /** A longer name, for a place with more room. */
  long_label: string | null;
}

export type LogLevel = "verbose" | "debug" | "info" | "warn" | "error" | "fatal";

/** A line of the log. */
export interface LogLine {
  timeMs: number;
  level: LogLevel;
  tag: string;
  message: string;
  thread: number;
}

/** Exit code and output of a shell command. */
export interface ShellResult {
  code: number;
  output: string;
}

/** Something that happened in an app. */
export type AppEvent =
  | { event: "started"; package: string }
  | { event: "first_frame"; afterMs: number }
  | { event: "activity"; name: string }
  | ({ event: "log" } & LogLine)
  | { event: "toast"; text: string }
  | { event: "notifications"; count: number }
  | { event: "shortcuts"; count: number }
  | { event: "open_url"; url: string }
  | { event: "install_app"; number: number; files: string[]; package: string; label: string }
  | { event: "open_ports"; ports: OpenPort[] }
  | { event: "resized"; width: number; height: number }
  | { event: "not_responding"; trace: string }
  | { event: "needs"; what: "browser" | "google_services" | "play_integrity" | "key_attestation" | "other_app"; package?: string; message: string }
  | { event: "ended"; reason: "stopped" }
  | { event: "ended"; reason: "finished"; code: number }
  | { event: "ended"; reason: "crashed"; trace: string };

/** What an APK file is. */
export interface AppPackage {
  package: string;
  label: string;
  versionName: string;
  versionCode: number;
  minSdk: number;
  targetSdk: number;
  /** Processors that its machine code is for. It is empty when the app has no machine code. */
  abis: string[];
  permissions: string[];
  mainActivity: string | null;
  /** A PNG file. It is only there with `iconSize`, and when the resources are enough to draw it. */
  icon?: Uint8Array;
  /** The SHA-256 of each signing certificate. It is empty without a valid signature. */
  signers: string[];
  /** The certificates that the maker used before, oldest first. */
  lineage: string[];
  /** Why the signature is not valid. */
  signatureError: string | null;
}

/** Whether apps can start. */
export interface PlatformStatus {
  installed: boolean;
  api: number;
  /** Processor types whose libraries are there. */
  abis: string[];
  /** Why a setup is needed. */
  reason: "missing" | "incomplete" | "outdated" | "missing_abi" | null;
  /** The same for people. */
  message: string | null;
  /** Bytes that a setup downloads. It is null when Google's list could not be read. */
  downloadSize: number | null;
  /** What a setup does now, or how the last one failed. */
  setup: SetupEvent | null;
  /** The browser that shows the web pages of apps. Other apps need none. */
  browser: BrowserStatus;
}

/** Which browser shows the web pages of apps. */
export interface BrowserStatus {
  installed: boolean;
  /** A setup got it. */
  own: boolean;
  version: string | null;
  path: string | null;
  /** Why there is something to do. A setup can help with `missing` and `outdated`. */
  reason: "missing" | "outdated" | "unsupported" | null;
  /** The same for people. */
  message: string | null;
  /** Bytes that a setup downloads for it. */
  downloadSize: number;
  /** Address of Google's terms for the browser of a setup. */
  terms: string;
}

/** Google's license for the platform files. */
export interface License {
  id: string;
  text: string;
}

/** What a setup does now. */
export type SetupEvent =
  | { event: "waiting" }
  | { event: "download"; done: number; total: number }
  | { event: "interrupted"; seconds: number }
  | { event: "verify"; done: number; total: number }
  | { event: "unpack"; name: string; done: number; total: number }
  | { event: "prepare" }
  | { event: "finished"; warning?: string }
  | { event: "failed"; error: { kind: string; message: string } };
