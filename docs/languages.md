---
title: Languages
description: BareAPK from Rust, Python, JavaScript, Go, Java, Kotlin, C#, Ruby and C.
order: 4
---

Each package starts the `bareapk` program and talks to it. An app that crashes never takes your program with it. The packages for
Python and JavaScript bring the program along. The others need it on the `PATH`. Run `bareapk setup` once before the first app.

The packages for Java, C# and Ruby are in no registry yet. They are in the folder
[`bindings`](https://github.com/loruorg/bareapk/tree/main/bindings) of the repository.

What [needs no app](control.md#without-an-app) is a method of the runtime, for example `runtime.inspect("notes.apk")` in Python. Ruby
has `inspect_apk`, because each object of Ruby has an `inspect`. In Rust they are `AppPackage::inspect`, `Runtime::platform_status`,
`platform_license`, `set_up`, `cancel_setup` and `forget`.

## Python

```sh
pip install bareapk
```

```python
from bareapk import Runtime

with Runtime() as runtime, runtime.start("notes.apk") as app:
    app.tap("text=New note")
    app.type_text("Buy guavas")
    open("notes.png", "wb").write(app.screenshot())
```

## JavaScript

```sh
npm install @bareapk/bareapk
```

```js
import { Runtime } from "@bareapk/bareapk";

const runtime = new Runtime();
const app = await runtime.start("notes.apk", { profile: "work" });
await app.tap("text=New note");
await app.typeText("Buy guavas");
const png = await app.screenshot();
await runtime.close();
```

## Rust

```sh
cargo add bareapk
```

```rust
let app = bareapk::Runtime::open()?.app("notes.apk").profile("work").start()?;
app.wait_for("text=New note", Duration::from_secs(10))?.tap()?;
app.type_text("Buy guavas")?;
std::fs::write("notes.png", app.screenshot()?)?;
```

`app.frame()` returns the last picture from shared memory without a question to the app. Use it for a live view.

## Go

```sh
go get github.com/loruorg/bareapk/bindings/go
```

```go
runtime, err := bareapk.Open(nil)
app, err := runtime.Start(ctx, bareapk.StartOptions{Apk: "notes.apk"})
err = app.Tap(ctx, "text=New note", nil)
png, err := app.Screenshot(ctx)
```

## Java and Kotlin

```java
try (Runtime runtime = new Runtime(); App app = runtime.start(Path.of("notes.apk"))) {
    app.tap("text=New note");
    app.typeText("Buy guavas");
    byte[] png = app.screenshot();
}
```

## C#

```csharp
await using var runtime = new Runtime();
var app = await runtime.StartAsync(new StartOptions { Apk = "notes.apk" });
await app.TapAsync("text=New note");
byte[] png = await app.ScreenshotAsync();
```

## Ruby

```ruby
BareAPK.open do |runtime|
  app = runtime.start("notes.apk")
  app.tap("text=New note")
  File.binwrite("notes.png", app.screenshot)
end
```

## C and C++

```c
bareapk_app *app = bareapk_start("{\"apk\": \"notes.apk\"}");
bareapk_text_free(bareapk_act(app, "tap", "{\"selector\": \"text=New note\"}"));
bareapk_app_free(app);
```

`bareapk_call` does what [needs no app](control.md#without-an-app), such as `inspect` and `setup`.

[`bareapk.h`](https://github.com/loruorg/bareapk/blob/main/crates/bareapk-ffi/include/bareapk.h) describes each function. Each
[release](https://github.com/loruorg/bareapk/releases) has it with the shared and the static library, in the file `bareapk-c-VERSION-` and the
name of your system.
