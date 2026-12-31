# bareapk

BareAPK opens an Android app as a normal program on macOS, Windows and Linux. There is no emulator, no virtual machine and no phone to boot.
The unchanged framework of Android 14 runs on a runtime written in Rust. Each app is one process with its own data folder.

This crate is the program and the Rust interface.

```sh
cargo install --locked bareapk
bareapk setup
bareapk run notes.apk
```

`setup` downloads about 700 MB of Android files from Google, once, after you accept Google's license.

```rust
let app = bareapk::Runtime::open()?.app("notes.apk").profile("work").start()?;
app.wait_for("text=New note", Duration::from_secs(10))?.tap()?;
app.type_text("Buy guavas")?;
std::fs::write("notes.png", app.screenshot()?)?;
```

A program that uses the crate needs `bareapk` beside it or on the `PATH`, because each app runs in a process of its own.

Apps that need Google Play services or Play Integrity do not work. [Compatibility](https://bareapk.com/compatibility) has the
tested apps and systems, and [the documentation](https://bareapk.com/docs/install) has the rest.

Website: [bareapk.com](https://bareapk.com). Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
