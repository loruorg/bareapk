# BareAPK for JavaScript

Run and automate Android apps on macOS, Windows and Linux without an emulator. For Node.js 20 or newer, with types.

The package is in no registry yet. Build it in this folder with `npm install && npm run build`, and add the folder to your project with
`npm install PATH`. It uses the `bareapk` program on the `PATH`. [Install that](https://bareapk.com/docs/install) first, and run
`bareapk setup` once. It downloads about 700 MB of Android files from Google, after you accept Google's license.

```js
import { writeFile } from "node:fs/promises";
import { Runtime } from "@bareapk/bareapk";

const runtime = new Runtime();
const app = await runtime.start("notes.apk");
await app.tap("text=New note");
await app.typeText("Buy guavas");
await writeFile("notes.png", await app.screenshot());
await runtime.close();
```

Each app is a process with its own data folder, so many apps can run at the same time. Several copies of one app each need a
profile of their own: `runtime.start(apk, { profile: "copy-1" })`.

The interface can still change before version 1.0. Apps that need Google Play services or Play Integrity do not work.
[Compatibility](https://bareapk.com/compatibility) lists the tested apps.

Website and documentation: [bareapk.com](https://bareapk.com). Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
