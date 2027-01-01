// One session of Appium with an app in BareAPK: node session.mjs PROGRAM APK FOLDER [OPTIONS OF `bareapk run`...]
import { spawn } from "node:child_process";
import { openSync, mkdirSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const [program, apk, folder, ...options] = process.argv.slice(2);
if (!folder) {
  console.error("usage: node session.mjs PROGRAM APK FOLDER [OPTIONS OF `bareapk run`...]");
  process.exit(2);
}
const APP = "com.mablanco.pricegrab";
const FIELD = { using: "class name", value: "android.widget.EditText" };
const NEXT_START_MS = 30_000;
mkdirSync(folder, { recursive: true });

/** A free port of this computer. */
const port = () =>
  new Promise((resolve, reject) => {
    const server = createServer().on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
const [adbPort, devicePort, appiumPort] = [await port(), await port(), await port()];
const home = dirname(fileURLToPath(import.meta.url));
// A server of adb for this session alone, because another one can have other devices.
const env = { ...process.env, ANDROID_ADB_SERVER_PORT: String(adbPort), APPIUM_HOME: home };
const adb = join(process.env.ANDROID_HOME ?? "", "platform-tools", "adb");

const start = (command, args, log) => {
  const file = openSync(join(folder, log), "w");
  return spawn(command, args, { env, cwd: process.cwd(), stdio: ["ignore", file, file] });
};
const run = (command, args) =>
  new Promise((resolve, reject) => {
    let text = "";
    const child = spawn(command, args, { env });
    child.stdout.on("data", (part) => (text += part));
    child.stderr.on("data", (part) => (text += part));
    child.on("error", reject).on("close", () => resolve(text));
  });
const until = async (what, ms, look) => {
  for (const end = Date.now() + ms; Date.now() < end; ) {
    const found = await look().catch(() => undefined);
    if (found) return found;
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
  throw new Error(`${what} did not come in ${ms / 1000} s`);
};

const server = `http://127.0.0.1:${appiumPort}`;
let session = "";
let failed = 0;
const ask = async (method, path, body) => {
  const headers = { "content-type": "application/json" };
  const signal = AbortSignal.timeout(120_000);
  const answer = await fetch(server + path, { method, headers, body: body && JSON.stringify(body), signal });
  const { value } = await answer.json();
  if (!answer.ok) throw new Error(`${value.error}: ${value.message}`);
  return value;
};
const on = (method, path, body) => ask(method, `/session/${session}${path}`, body);
const mobile = (name, argument = {}) => on("POST", "/execute/sync", { script: `mobile: ${name}`, args: [argument] });
const step = async (name, wanted, work) => {
  const begin = Date.now();
  try {
    const got = await work();
    const text = JSON.stringify(got ?? null);
    const isRight = wanted === undefined || text === JSON.stringify(wanted);
    failed += isRight ? 0 : 1;
    console.log(`${isRight ? "ok  " : "FAIL"} ${String(Date.now() - begin).padStart(6)} ms  ${name}: ${text.slice(0, 120)}`);
    return got;
  } catch (error) {
    failed += 1;
    console.log(`FAIL ${String(Date.now() - begin).padStart(6)} ms  ${name}: ${error.message}`);
    return undefined;
  }
};
const id = (element) => Object.values(element)[0];
const fields = () => on("POST", "/elements", FIELD);

const device = start(program, ["run", apk, "--headless", "--offline", "--adb", String(devicePort), "--log", "info", ...options], "app.log");
const appium = start(process.execPath, [join(home, "node_modules/appium/index.js"), "server", "--address", "127.0.0.1", "--port", String(appiumPort), "--log-no-colors"], "appium.log");
try {
  const udid = `127.0.0.1:${devicePort}`;
  await until("the app", 60_000, async () => (await run(adb, ["connect", udid])).includes("connected to"));
  await until("the server of Appium", 60_000, async () => (await fetch(`${server}/status`)).ok);
  await step("the session begins", undefined, async () => {
    const capabilities = { platformName: "Android", "appium:automationName": "UiAutomator2", "appium:udid": udid, "appium:adbPort": adbPort, "appium:appPackage": APP };
    const made = await ask("POST", "/session", { capabilities: { alwaysMatch: capabilities, firstMatch: [{}] } });
    session = made.sessionId;
    return made.capabilities.appActivity;
  });
  if (session) {
    await step("the package in front", APP, () => on("GET", "/appium/device/current_package"));
    const [price] = (await step("fields", undefined, fields)) ?? [];
    if (price) {
      await step("a person types", undefined, () => on("POST", `/element/${id(price)}/value`, { text: "12.5" }));
      await step("the text", "12.5", () => on("GET", `/element/${id(price)}/text`));
      await step("the field is empty", undefined, () => on("POST", `/element/${id(price)}/clear`, {}));
    }
    await step("contexts", ["NATIVE_APP"], () => on("GET", "/contexts"));
    const clip = Buffer.from("two offers").toString("base64");
    await step("the clipboard gets a text", undefined, () => mobile("setClipboard", { content: clip, contentType: "plaintext" }));
    await step("the clipboard", clip, () => mobile("getClipboard"));
    const area = { left: 100, top: 300, width: 600, height: 900, direction: "down", percent: 0.8 };
    await step("scroll", undefined, () => mobile("scrollGesture", area));
    await step("a picture", undefined, async () => {
      const png = Buffer.from(await on("GET", "/screenshot"), "base64");
      writeFileSync(join(folder, "appium.png"), png);
      return png.length;
    });
    await step("turn", undefined, () => on("POST", "/orientation", { orientation: "LANDSCAPE" }));
    await step("the screen lies on its side", "LANDSCAPE", () => on("GET", "/orientation"));
    await step("turn back", undefined, () => on("POST", "/orientation", { orientation: "PORTRAIT" }));
    const text = async () => on("GET", `/element/${id((await fields())[0])}/text`);
    await step("a price", undefined, async () => on("POST", `/element/${id((await fields())[0])}/value`, { text: "7.5" }));
    await step("back", undefined, () => on("POST", "/back", {}));
    const isHome = async () => (await on("GET", "/source")).includes('package="android"');
    await step("the home screen covers the app", true, () => until("the home screen", NEXT_START_MS, isHome));
    await step("the app waits behind it", 3, () => mobile("queryAppState", { appId: APP }));
    await step("the app comes back", undefined, () => mobile("activateApp", { appId: APP }));
    await step("the price is still there", "7.5", () => until("a field", NEXT_START_MS, text));
    await step("the app ends", true, () => mobile("terminateApp", { appId: APP }));
    await step("it does not run", 1, () => mobile("queryAppState", { appId: APP }));
    await step("the home screen", true, isHome);
    await step("the app opens", undefined, () => mobile("activateApp", { appId: APP }));
    await step("its fields are there again", 6, () => until("a field", NEXT_START_MS, async () => (await fields()).length));
    await step("it is in front", 4, () => mobile("queryAppState", { appId: APP }));
    await step("the session ends", undefined, () => ask("DELETE", `/session/${session}`));
  }
} finally {
  appium.kill();
  device.kill();
  await run(adb, ["kill-server"]);
}
console.log(failed ? `${failed} steps have failed` : "all steps are right");
process.exit(failed ? 1 : 0);
