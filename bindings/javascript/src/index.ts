import { resolve } from "node:path";
import { Driver } from "./driver.js";
import { Actions, Methods, type StartOptions } from "./generated.js";
import { findProgram } from "./program.js";
import type { AppEvent, AppPackage, Info, SetupEvent } from "./types.js";

export { BareApkError } from "./driver.js";
export type { StartOptions } from "./generated.js";
export type * from "./types.js";

/** A running app. */
export class App extends Actions implements AsyncDisposable {
  readonly #driver: Driver;

  /** Made by {@link Runtime.start}. */
  constructor(
    driver: Driver,
    readonly id: string,
  ) {
    super();
    this.#driver = driver;
  }

  protected async act<T>(action: string, args: object): Promise<T> {
    const result = await this.#driver.ask<T | { png: string }>("act", { app: this.id, action, arguments: args });
    const isPicture = typeof result === "object" && result !== null && "png" in result;
    return isPicture ? (new Uint8Array(Buffer.from(result.png, "base64")) as T) : result;
  }

  /** Events since the start, until the app ends. */
  events(): AsyncGenerator<AppEvent, void, undefined> {
    return this.#driver.events(this.id);
  }

  /** Lets the app save its state and ends it. */
  async stop(): Promise<void> {
    await this.#driver.ask("stop", { app: this.id });
  }

  async [Symbol.asyncDispose](): Promise<void> {
    const running = await this.#driver.ask<{ id: string }[]>("list", {});
    if (running.some((app) => app.id === this.id)) await this.stop();
  }
}

export interface RuntimeOptions {
  /** The `bareapk` program, when it is not installed with this package or on the PATH. */
  program?: string;
  /** Folder for profiles and platform files, in place of the one of the user. */
  data?: string;
  /** Platform folder, in place of an installed one. */
  image?: string;
  /** More arguments for the program. */
  args?: readonly string[];
}

/** Starts apps. Closing it stops all of them. */
export class Runtime extends Methods implements AsyncDisposable {
  readonly #driver: Driver;

  constructor(options: RuntimeOptions = {}) {
    super();
    const args = [...(options.args ?? [])];
    if (options.data) args.push("--data", options.data);
    if (options.image) args.push("--image", options.image);
    this.#driver = new Driver(options.program ?? findProgram(), [...args, "driver"]);
  }

  /** Starts an app and resolves when it answers. */
  async start(apk: string, options: Omit<StartOptions, "apk"> = {}): Promise<App> {
    const running = await this.#driver.ask<Info & { id: string }>("start", { ...options, apk: resolve(apk) });
    return new App(this.#driver, running.id);
  }

  protected async ask<T>(method: string, args: object, onEvent?: (event: SetupEvent) => void): Promise<T> {
    const result = await this.#driver.ask<T>(method, args, onEvent);
    if (method !== "inspect") return result;
    const { icon, ...app } = result as Omit<AppPackage, "icon"> & { icon?: string };
    return (icon === undefined ? app : { ...app, icon: new Uint8Array(Buffer.from(icon, "base64")) }) as T;
  }

  /** Stops all apps. */
  close(): Promise<void> {
    return this.#driver.close();
  }

  [Symbol.asyncDispose](): Promise<void> {
    return this.close();
  }
}
