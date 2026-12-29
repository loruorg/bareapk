# BareAPK for Go

Run and automate Android apps on macOS, Windows and Linux without an emulator.

```sh
go get github.com/loruorg/bareapk/bindings/go
```

The package uses the `bareapk` program on the `PATH`. [Install it](https://bareapk.com/docs) first.

```go
runtime, err := bareapk.Open(nil)
if err != nil {
	log.Fatal(err)
}
defer runtime.Close()

app, err := runtime.Start(ctx, bareapk.StartOptions{Apk: "notes.apk"})
if err != nil {
	log.Fatal(err)
}
app.Tap(ctx, "text=New note", nil)
app.TypeText(ctx, "Buy guavas", nil)
png, err := app.Screenshot(ctx)
```

Website and documentation: [bareapk.com](https://bareapk.com). Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
