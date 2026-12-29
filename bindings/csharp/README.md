# BareAPK for .NET

Run and automate Android apps on macOS, Windows and Linux without an emulator. For .NET 8 or newer.

The package uses the `bareapk` program on the `PATH`. [Install it](https://bareapk.com/docs) first.

```csharp
await using var runtime = new Runtime();
var app = await runtime.StartAsync(new StartOptions { Apk = "notes.apk" });
await app.TapAsync("text=New note");
await app.TypeTextAsync("Buy guavas");
await File.WriteAllBytesAsync("notes.png", await app.ScreenshotAsync());
```

Website and documentation: [bareapk.com](https://bareapk.com). Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
