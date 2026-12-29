# BareAPK for Ruby

Run and automate Android apps on macOS, Windows and Linux without an emulator.

The package uses the `bareapk` program on the `PATH`. [Install it](https://bareapk.com/docs) first.

```ruby
require "bareapk"

BareAPK.open do |runtime|
  app = runtime.start("notes.apk")
  app.tap("text=New note")
  app.type_text("Buy guavas")
  File.binwrite("notes.png", app.screenshot)
end
```

Website and documentation: [bareapk.com](https://bareapk.com). Source: [github.com/loruorg/bareapk](https://github.com/loruorg/bareapk).
