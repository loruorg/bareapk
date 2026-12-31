# BareAPK for JavaScript

Run and automate Android apps on macOS, Windows and Linux without an emulator. For Node.js 20 or newer, with types.

```sh
npm install bareapk
npx bareapk setup
```

The package brings the program for macOS and Linux. On Windows, get it with `pip install bareapk` or as a
[download](https://bareapk.com/docs/install), and put it on the `PATH`.

`setup` downloads about 700 MB of Android files from Google, once, after you accept Google's license.

```js
import { writeFile } from "node:fs/promises";
import { Runtime } from "bareapk";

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
