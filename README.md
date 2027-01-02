# BareAPK

BareAPK opens an Android app as a normal program on macOS, Windows and Linux. There is no emulator, no virtual machine and no phone to boot.

<img src="docs/images/pipes.png" width="300" alt="The puzzle game Pipes from F-Droid in BareAPK, with a level that is almost solved">

The unchanged framework of Android 14 runs on a runtime written in Rust. Each app is one process with its own data folder.

Website and documentation: [bareapk.com](https://bareapk.com)

## Install

```sh
pip install bareapk
```

`npm install -g @bareapk/bareapk` and `cargo install --locked bareapk` give you the same program. The [releases](https://github.com/loruorg/bareapk/releases)
have it as a download for macOS, Windows and Linux, each for x86-64 and arm64.

## Open your first app

```sh
bareapk setup
curl -LO https://f-droid.org/repo/com.sidhant.pipes_22.apk
bareapk run com.sidhant.pipes_22.apk
```

`setup` downloads about 700 MB of Android files from Google, once, after you accept Google's license. BareAPK keeps about 230 MB of them.

## Use apps from a program

```python
from bareapk import Runtime

with Runtime() as runtime, runtime.start("notes.apk") as app:
    app.tap("text=New note")
    app.type_text("Buy guavas")
    open("notes.png", "wb").write(app.screenshot())
```

[The other languages](https://bareapk.com/docs/languages) are JavaScript, Rust, Go, Java, Kotlin, C#, Ruby and C. There is also an
[HTTP API](https://bareapk.com/docs/http-api), an [MCP server](https://bareapk.com/docs/mcp) for AI clients, and a connection for
[adb and Android Studio](https://bareapk.com/docs/adb).

## What works

This is version 0.2.1. Its commands and interfaces can still change.

50 of 50 apps from F-Droid start and show their first screen. All of them pass a script that uses them from start to end.

On a Ryzen 9 7900X with Debian 13, without a network, the median of these apps shows its first picture 36 ms after its very first start and
26 ms after later starts. While it is open it uses 9 MB of memory, 4 MB of them its own. 50 sessions of one app use 152 MB together at rest.

Apps can be written in Java or Kotlin, with views or Compose, and can have native code for arm64, 32-bit Arm and x86-64. OpenGL ES works up to version 3.2, and games that need Vulkan get [that of your computer](docs/graphics.md).
Apps with several processes run too, such as Firefox and Chromium.

These things do not work:

- Google Play services, and with them Google sign-in, Google Maps and push messages of Firebase
- Play Integrity, so banking apps and some games refuse to run
- video with copy protection (DRM)
- the camera of your computer. An app finds no camera, or [those that you describe](docs/device.md#cameras-and-sensors), which see a picture or a film
- Bluetooth connections, NFC, fingerprints, calls and SMS
- Vulkan in apps with 32-bit code
- web pages in apps on Ubuntu without an installed Chrome, Chromium, Edge or Brave

[Compatibility](https://bareapk.com/compatibility) lists the tested apps by name and the state of each system.

BareAPK is no sandbox: native code of an app runs with the rights of your user. Open only apps that you trust. [SECURITY.md](SECURITY.md) says more.

## Build it

```sh
git clone https://github.com/loruorg/bareapk
cd bareapk
cargo build --release -p bareapk
```

All code is Rust, and no dependency compiles C. [docs/architecture.md](docs/architecture.md) explains the design, and
[CONTRIBUTING.md](CONTRIBUTING.md) has the checks that a change must pass.

## Stars

<a href="https://gitdebt.com/loruorg/bareapk?ref=readme">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.gitdebt.com/api/repos/loruorg/bareapk/chart.svg?theme=dark&animate=1" />
    <img alt="Cumulative GitHub stars for loruorg/bareapk over time" src="https://api.gitdebt.com/api/repos/loruorg/bareapk/chart.svg?theme=light&animate=1" />
  </picture>
</a>

## Contributors

<a href="https://gitdebt.com/loruorg/bareapk?ref=readme">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.gitdebt.com/api/repos/loruorg/bareapk/stats/contributors.svg?theme=dark&animate=1" />
    <img alt="Everyone who has landed commits in loruorg/bareapk, ranked by commit count" src="https://api.gitdebt.com/api/repos/loruorg/bareapk/stats/contributors.svg?theme=light&animate=1" />
  </picture>
</a>

## License

[Apache-2.0](LICENSE). Android is a trademark of Google LLC. BareAPK is an independent project and has no connection with Google.
