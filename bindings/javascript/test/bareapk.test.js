// The tests use the built-in test app. Build it with `cargo build -p bareapk --all-features`.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { fileURLToPath } from "node:url";
import { BareApkError, Runtime } from "../dist/index.js";

const suffix = process.platform === "win32" ? ".exe" : "";
const target = join(process.env.CARGO_TARGET_DIR ?? join(import.meta.dirname, "../../../target"), "debug");
const folder = mkdtempSync(join(tmpdir(), "bareapk-"));
const apk = join(folder, "test.apk");
writeFileSync(apk, "");
const program = join(target, `bareapk${suffix}`);
const args = ["--session-program", join(target, `bareapk-test-session${suffix}`)];
const runtime = new Runtime({ program, data: folder, image: folder, args });
after(() => runtime.close());
const start = () => runtime.start(apk, { width: 720, height: 1280, density: 320 });

test("input and views", async () => {
  await using app = await start();
  await app.tap("id=count");
  await app.tapAt(100, 400);
  assert.equal((await app.waitFor("class=Button")).text, "Taps: 2");
  await app.typeText("guava", { selector: "id=field" });
  assert.equal((await app.find("id=field"))[0]?.text, "guava");
  await app.swipe([10, 10], [10, 200], { durationMs: 20 });
});

test("the rest", async () => {
  await using app = await start();
  assert.deepEqual([...(await app.screenshot()).slice(1, 4)], [0x50, 0x4e, 0x47]);
  // The last byte of the width in the header of the file.
  assert.equal((await app.icon({ size: 64 }))[19], 64);
  assert.equal((await app.icon({ size: 64, shortcut: "new" }))[19], 32);
  const info = await app.info();
  assert.deepEqual([info.package, info.versionCode, info.apiLevel], ["com.bareapk.test", 1, 34]);
  await app.setClipboard("copied");
  assert.equal((await app.getClipboard()).text, "copied");
  assert.equal((await app.shell("echo")).output, "echo\n");
  assert.equal((await app.logs({ limit: 1 }))[0]?.message, "started");
});

test("events and errors", async () => {
  const app = await start();
  await assert.rejects(app.waitFor("text=Nothing", { timeoutMs: 50 }), (error) => {
    return error instanceof BareApkError && error.kind === "timeout";
  });
  await app.stop();
  const kinds = [];
  for await (const event of app.events()) kinds.push(event.event);
  assert.deepEqual(kinds, ["started", "activity", "first_frame", "ended"]);
  await assert.rejects(app.info(), BareApkError);
});

test("what needs no app", async () => {
  const status = await runtime.platform({ abi: "x86_64" });
  assert.deepEqual([status.installed, status.reason, status.abis], [false, "missing", []]);
  assert.equal((await runtime.cancelSetup()).cancelled, false);
  assert.equal((await runtime.forget("/no/such.apk")).forgotten, false);
  const invalid = (error) => error instanceof BareApkError && error.kind === "invalid_request";
  await assert.rejects(runtime.inspect(apk, { iconSize: 48 }), invalid);
  await assert.rejects(runtime.setup(false), invalid);
});

test("events of a setup", async () => {
  // A platform without files is enough for a setup that finds nothing to do.
  const data = mkdtempSync(join(tmpdir(), "bareapk-"));
  mkdirSync(join(data, "platforms/android-34"), { recursive: true });
  const info = { version: 1, rules: 1000, api: 34, release: "14", abis: ["arm64-v8a"] };
  writeFileSync(join(data, "platforms/android-34/image.json"), JSON.stringify(info));
  // On a Mac, a setup also looks for Vulkan.
  mkdirSync(join(data, "vulkan"));
  writeFileSync(join(data, "vulkan/libMoltenVK.dylib"), "");
  await using own = new Runtime({ program, data, args });
  const kinds = [];
  const status = await own.setup(true, { browser: false }, (event) => kinds.push(event.event));
  assert.deepEqual(kinds, ["prepare", "finished"]);
  assert.deepEqual([status.installed, status.api, status.downloadSize, status.setup], [true, 34, 0, null]);
});

test("a program that is not there", async () => {
  const missing = new Runtime({ program: "/no/such/program" });
  await assert.rejects(missing.start(apk), /pip install bareapk.*bareapk\.com/);
});

test("the command of a computer without a program does not look for itself on the PATH", () => {
  const command = fileURLToPath(new URL("../dist/cli.js", import.meta.url));
  const { status, stderr } = spawnSync(process.execPath, [command, "--version"], { encoding: "utf8", timeout: 20_000 });
  assert.equal(status, 1);
  assert.match(stderr, /no program for .*pip install bareapk.*bareapk\.com/);
});
