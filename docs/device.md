---
title: The phone
description: Choose the phone that an app sees. Its model, screen, battery, place, network and files.
order: 4.5
---

An app asks the phone for its model, its battery, its place and much more. Without `device` it sees the phone of BareAPK. With
`device` you say what it sees:

```python
from bareapk import Runtime

phone = {
    "identity": {"brand": "google", "manufacturer": "Google", "model": "Pixel 8", "device": "shiba"},
    "screen": {"width": 1080, "height": 2400, "density": 420},
    "battery": {"percent": 76, "plugged": "none"},
    "place": {"latitude": 52.5163, "longitude": 13.3777, "accuracy": 8},
}
with Runtime() as runtime, runtime.start("notes.apk", device=phone) as app:
    print(app.shell("getprop ro.product.model"))
```

Each field is optional. What you leave out stays as it is without `device`. Java code, machine code, `adb shell` and web pages in the
app get the same answer.

On the command line, the same object is in a file:

```sh
bareapk run notes.apk --device pixel.json
```

## Change an open app

```python
app.set_device({"battery": {"percent": 9}, "network": {"kind": "mobile"}})
```

Objects are merged field by field. A list is replaced as a whole. `None` (`null` in JSON) takes a field back to its value without
`device`. The app hears of it at once, as on a phone: through its listeners, its broadcasts and its callbacks.

The model, the system and the processor cannot change while an app is open. Then `set_device` fails with `needs_restart` and changes
nothing. The tables below mark what can change with "live".

`get_device` gives all values as the app sees them now. `not_supported` beside them lists the fields that the app sees and that do
nothing, such as a sensor without values.

## Photos, downloads and other files

`files` puts files on the phone, with a text or with a file of your computer. Apps find a file below `/sdcard` also in the gallery and in
the list of downloads:

```python
app.set_device({"files": [
    {"path": "/sdcard/DCIM/Camera/beach.jpg", "file": "/home/anna/beach.jpg", "modified_at": 1722853230000},
    {"path": "/sdcard/Download/notes.txt", "text": "Buy guavas"},
]})
```

The app needs the permission for photos, as on a phone. It can delete such a file, and the file comes back with the next start. Your own
file on the computer never changes.

## Web pages

A page in an app gets its answers from the same fields: user agent, processors, memory, screen, languages, time zone, battery, network
and place, and in WebGL the names and limits of `graphics`. Its workers and the headers of its requests say the same. So you can leave
`web` out. `web.browser_version` changes the number that a page sees. What the page can do still depends on the browser of your
computer, so a number that is far away from it does not fit.

Your computer draws the page. On macOS and Windows a page also finds the fonts of your computer.

## What has to fit

BareAPK checks the object before the app starts, and the message names the field: `device.battery.percent is 140. It must be 0 to 100.`

- Values that say the same thing must be the same. `build.fingerprint` has the brand, the device and the build in it, so it has to agree
  with `identity` and `build`.
- A fact has one place. `ro.product.model` comes from `identity.model`, so it cannot stand in `build.properties` too.
- Each phone has Android 14.
- An app sees only what its permissions allow. Without them, it gets no phone number and no name of the Wi-Fi network.

Checks that need a real phone, such as Google's device check or keys in its hardware, answer that they are not available. The event
`needs` names them.

## Fields

<!-- From here on `cargo xtask bindings` writes this page. The texts are in `crates/bareapk-control/src/phone`. -->
