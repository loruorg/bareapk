# BareAPK for Java and Kotlin

Run and automate Android apps on macOS, Windows and Linux without an emulator. For Java 17 or newer. It has no dependencies.

The package uses the `bareapk` program on the `PATH`. [Install it](https://bareapk.com/docs) first.

```java
try (Runtime runtime = new Runtime(); App app = runtime.start(Path.of("notes.apk"))) {
    app.tap("text=New note");
    app.typeText("Buy guavas");
    Files.write(Path.of("notes.png"), app.screenshot());
}
```

Website and documentation: [bareapk.com](https://bareapk.com). Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
