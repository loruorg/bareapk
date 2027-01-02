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

The model, the system, the processor and the list of sensors cannot change while an app is open. Then `set_device` fails with
`needs_restart` and changes nothing. Of a sensor, `values` and `noise` can change. The tables below mark what can change with
"live".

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

## Contacts, messages, calls and events

```python
app.set_device({
    "contacts": [{"name": "Ada Example", "numbers": ["+1 555 555 0101"], "emails": ["ada@example.org"]}],
    "messages": [{"number": "+1 555 555 0101", "text": "Dinner tonight?", "at": 1704448800000, "is_read": False}],
    "calls": [{"number": "+1 555 555 0101", "at": 1704362400000, "seconds": 75, "kind": "outgoing"}],
    "calendar": [{"title": "Lunch", "starts_at": 1704452400000, "ends_at": 1704456000000, "place": "Moon Cafe"}],
})
```

An app reads them with its permission for contacts, messages, calls or the calendar. Without it, the app gets a `SecurityException`.
Messages with the same number are one conversation, and a call shows the name of the contact with its number.

What the app adds itself stays when you change a list, and also after a new start. An entry that you take out of the list goes away.
When the app changes or deletes an entry, it stays like that until you take it out of the list.

An event with `is_all_day` lasts from one midnight to another, in UTC or in the time zone of the phone.

## Web pages

A page in an app gets its answers from the same fields: user agent, processors, memory, screen, languages, time zone, battery, network
and place, and in WebGL the names and limits of `graphics`. Its workers and the headers of its requests say the same. So you can leave
`web` out. `web.browser_version` changes the number that a page sees. What the page can do still depends on the browser of your
computer, so a number that is far away from it does not fit.

Your computer draws the page. On macOS and Windows a page also finds the fonts of your computer.

## Cameras and sensors

`cameras` is the list of cameras that an app finds. Each one needs only `facing`. `view` names a picture or a film on your computer that
the camera sees:

```python
app.set_device({"cameras": [
    {"facing": "back", "width": 4080, "height": 3072, "orientation": 90, "view": "/home/anna/ticket.jpg"},
    {"facing": "front", "width": 3648, "height": 2736, "orientation": 270},
]})
```

Without `view`, the camera sees a room that BareAPK draws. A film begins again at its end. A new `view` reaches an app that has the
camera open. The app needs the permission for the camera, as on a phone.

`sensors` is the whole list of sensors, in place of the usual three. A sensor says its `values`, and `noise` is the size of its small
changes at rest:

```python
phone["sensors"] = [
    {"type": "android.sensor.accelerometer", "name": "Accelerometer", "values": [0.0, 0.0, 9.81], "noise": 0.02},
    {"type": "android.sensor.light", "name": "Light", "values": [120]},
]
```

## Other apps

`apps` lists what else is on the phone. An app finds these apps in the package manager, with their name, version, icon and dates:

```python
app.set_device({"apps": [
    {"package": "org.example.notes", "name": "Notes", "version_name": "2.5", "icon": "/home/anna/notes.png"},
]})
```

A phone with an `identity.device` or with `apps` also has the apps that come with Android, such as the settings, the file picker, a
keyboard, a browser and, with a SIM slot, the app for calls. List one of them to change its name or version. A camera, a launcher or a
keyboard of a maker takes the place of the one from Android.

An app that is made for Android 11 or later sees only the apps that it names in `<queries>`, and those that every app sees, such as the
settings. For the others it gets the same answer as for an app that is not installed.

The list has only the facts about these apps, and no code of them runs. When an app opens one, BareAPK opens its own screen or your
browser if it can do the same: settings, files, contacts, calendar, clock and links. Otherwise the app goes on as if the other one did
not react, a caller that waits for a result gets `RESULT_CANCELED`, and the event `needs` names the package.

Each app in the list has a signature that BareAPK makes from the name of its package. It is not the one of its real maker, so an app that
compares it with the real one finds a difference.

A change in an open app sends `PACKAGE_ADDED`, `PACKAGE_REPLACED` and `PACKAGE_REMOVED`.

## Features

`features` changes what `hasSystemFeature` and `pm list features` say. Most of the list follows from the other fields: `sensors`,
`cameras`, `sim`, `bluetooth`, `audio` and `memory.is_low_ram`. So a field and a feature that contradict each other are an error.

A list that names a feature also speaks for the parts of it. With `android.hardware.telephony` and without
`android.hardware.telephony.calling`, the phone does not have the second one, as an older phone.

Some hardware has no counterpart on your computer. With `android.hardware.nfc`, `android.hardware.fingerprint`,
`android.hardware.wifi.direct` and others like them, the app finds it switched off: NFC is not enabled, and no finger is enrolled.
`not_supported` lists these features. The app does not see features of the graphics card that your card does not have.

## Sound and codecs

`audio` changes what an app hears about the sound of its phone: the rate, the buffer, the volumes and a headset. The sound still goes to
the output of your computer, at the rate of that output. A headset can come and go while the app is open:

```python
app.set_device({"audio": {"is_headset_plugged": True}})
```

A phone that starts with a low volume sounds as loud as one that starts with a high one, because your computer has a volume of its own.
When the app or you turn the volume down after the start, the sound gets softer.

`codecs` is the list that the app finds in `MediaCodecList`. BareAPK does the work of each codec in it. What BareAPK cannot decode or
encode is not in the list, so the app never opens a codec that fails. `not_supported` names each of these codecs, such as those for
protected films, and each size above the largest one of BareAPK, which is 4096 x 4096 for most types.

## Time

```python
app.set_device({"clock": {"offset_ms": -86400000}})
```

`clock.offset_ms` moves the clock of the phone away from that of your computer, here by one day into the past. Java code, machine code,
`adb shell`, the times of files and web pages show the same time. When it changes in an open app, the app gets
`ACTION_TIME_CHANGED`, and alarms for a time of day wait for the new one. `clock.started_at` says when somebody switched the phone on.
`uptimeMillis` and `elapsedRealtime` count from there.

Waiting does not change: a timer of five seconds takes five seconds, and sound and pictures keep their pace.

Servers stay in the present. With a clock that is far away, the certificates of servers are not valid for the app, as on a phone that
goes wrong. Web pages still open, because the browser checks certificates by the clock of your computer.

One case is left: an app for `x86_64` on an `x86_64` computer with Linux that was started without `device` reads the clock of the
computer in its machine code, and goes on with that after `set_device`. `get_device` then names `device.clock.offset_ms` in
`not_supported`.

## What has to fit

BareAPK checks the object before the app starts, and the message names the field: `device.battery.percent is 140. It must be 0 to 100.`

- Values that say the same thing must be the same. `build.fingerprint` has the brand, the device and the build in it, so it has to agree
  with `identity` and `build`.
- A fact has one place. `ro.product.model` comes from `identity.model`, so it cannot stand in `build.properties` too.
- Each phone has Android 14.
- An app sees only what its permissions allow. Without them, it gets no phone number and no name of the Wi-Fi network.

Checks that need a real phone, such as Google's device check or keys in its hardware, answer that they are not available. The event
`needs` names them.

BareAPK does not say that the phone's start was verified. Properties about that, such as `ro.boot.verifiedbootstate` or
`ro.boot.veritymode`, are absent, and `start` refuses a phone that gives one in `build.properties`.

## Fields

<!-- From here on `cargo xtask bindings` writes this page. The texts are in `crates/bareapk-control/src/phone`. -->

### apps

Other apps on the phone. An app sees them by the rules for package visibility. They cannot be opened.

| Field of each entry | Value | |
|---|---|---|
| `icon` | text | Path of a picture on this computer. Live. |
| `installed_at` | whole number | Milliseconds since 1970. Live. |
| `installer` | text | Such as `com.android.vending`. Live. |
| `is_system` | true or false | Live. |
| `name` | text | The label. Live. |
| `package` | text | Live. |
| `permissions` | list of texts | Live. |
| `target_sdk` | whole number from 1 | Live. |
| `updated_at` | whole number | Live. |
| `version_code` | whole number | Live. |
| `version_name` | text | Live. |

### audio

Sound.

| Field | Value | |
|---|---|---|
| `frames_per_buffer` | whole number from 16 to 8192 | `PROPERTY_OUTPUT_FRAMES_PER_BUFFER`. |
| `has_low_latency` | true or false | Feature `android.hardware.audio.low_latency`. |
| `has_pro` | true or false | Feature `android.hardware.audio.pro`. |
| `is_headset_plugged` | true or false | Live. |
| `sample_rate` | whole number from 8000 to 192000 | `PROPERTY_OUTPUT_SAMPLE_RATE`. |
| `volumes.alarm` | whole number from 0 to 15 | Live. |
| `volumes.music` | whole number from 0 to 25 | Live. |
| `volumes.notification` | whole number from 0 to 15 | Live. |
| `volumes.ring` | whole number from 0 to 15 | Live. |
| `volumes.system` | whole number from 0 to 15 | Live. |
| `volumes.voice_call` | whole number from 0 to 15 | Live. |

### battery

The battery.

| Field | Value | |
|---|---|---|
| `capacity_mah` | whole number from 1 | Live. |
| `current_ma` | whole number | Negative while it is discharged. Live. |
| `cycles` | whole number | Live. |
| `drain_per_hour` | number from 0 to 100 | Percent that it loses for each hour, or gains while plugged in. Without it the level stays. Live. |
| `health` | `good`, `overheat`, `dead`, `over_voltage`, `cold` | Live. |
| `is_power_save` | true or false | Battery saver. Live. |
| `percent` | whole number from 0 to 100 | Live. |
| `plugged` | `none`, `ac`, `usb`, `wireless` | Live. |
| `status` | `charging`, `discharging`, `full`, `not_charging` | Without it: from `plugged` and `percent`. Live. |
| `technology` | text | Such as `Li-ion`. Live. |
| `temperature` | number from -30 to 90 | Degrees Celsius. Live. |
| `voltage_mv` | whole number from 0 to 20000 | Live. |

### bluetooth

Bluetooth.

| Field | Value | |
|---|---|---|
| `address` | text | Apps get `02:00:00:00:00:00`, as on a phone. Live. |
| `is_on` | true or false | Live. |
| `paired` | list | Live. |
| `paired[].address` | text | Live. |
| `paired[].kind` | `headset`, `speaker`, `watch`, `car`, `computer`, `phone`, `keyboard`, `other` | Live. |
| `paired[].name` | text | Live. |

### build

The system of the phone. It is always Android 14.

| Field | Value | |
|---|---|---|
| `base_os` | text | `Build.VERSION.BASE_OS`. |
| `display` | text | `Build.DISPLAY`. Without it: `id`. |
| `fingerprint` | text | `Build.FINGERPRINT`. Without it, it is made from the other fields. When it says something else than they do, `start` fails and names both. |
| `first_api_level` | whole number from 1 to 34 | `ro.product.first_api_level`. |
| `host` | text | `Build.HOST`. |
| `id` | text | `Build.ID`, such as `AP2A.240805.005`. |
| `incremental` | text | `Build.VERSION.INCREMENTAL`. |
| `kernel_release` | text | `uname -r`, such as `5.15.148-android14-11-g...`. |
| `kernel_version` | text | `uname -v`. Without it, it has the time of the build. |
| `properties.bootimage` | names with values | Properties of `bootimage`. |
| `properties.odm` | names with values | Properties of `odm`. |
| `properties.product` | names with values | Properties of `product`. |
| `properties.system` | names with values | Properties of `system`. |
| `properties.system_ext` | names with values | Properties of `system_ext`. |
| `properties.vendor` | names with values | Properties of `vendor`. |
| `security_patch` | text | Such as `2024-08-05`. |
| `tags` | text | Without it: `release-keys`. |
| `time` | whole number | `Build.TIME` in milliseconds since 1970. Without it: the day of `security_patch`. |
| `type` | text | Without it: `user`. |
| `user` | text | `Build.USER`. |

### calendar

Events of the calendar.

| Field of each entry | Value | |
|---|---|---|
| `ends_at` | whole number | Milliseconds since 1970. Live. |
| `is_all_day` | true or false | From one midnight to another. Live. |
| `place` | text | Live. |
| `starts_at` | whole number | Milliseconds since 1970. Live. |
| `title` | text | Live. |

### calls

The call list.

| Field of each entry | Value | |
|---|---|---|
| `at` | whole number | Milliseconds since 1970. Live. |
| `kind` | `incoming`, `outgoing`, `missed` | Live. |
| `number` | text | Live. |
| `seconds` | whole number | How long they talked. Live. |

### cameras

All cameras, in order.

| Field of each entry | Value | |
|---|---|---|
| `apertures` | list of numbers | Live. |
| `facing` | `back`, `front`, `external` | Live. |
| `focal_lengths` | list of numbers | Millimeters. Live. |
| `has_flash` | true or false | Live. |
| `height` | whole number from 1 | Live. |
| `level` | `limited`, `full`, `level_3`, `external` | Live. |
| `orientation` | whole number from 0 to 270 | Degrees. Live. |
| `sensor_height` | number | Live. |
| `sensor_width` | number | Millimeters. Live. |
| `view` | text | Path of a picture or film on this computer that the camera sees. It fills the picture of the camera. Apps often show and read only the middle, so a code there takes at most a third of the width. Live. |
| `width` | whole number from 1 | Pixels of the sensor. Live. |

### clock

The clock of the phone.

| Field | Value | |
|---|---|---|
| `offset_ms` | whole number | Added to the clock of the computer. Live. |
| `started_at` | whole number | When the phone was switched on, in milliseconds since 1970 by its own clock. `uptime` and `elapsedRealtime` count from it. Without it: some time within the last nine days, which each phone keeps. |

### codecs

`MediaCodecList`, in order. BareAPK plays with its own codec behind the name. A name without one behind it stands in `not_supported`.

| Field of each entry | Value | |
|---|---|---|
| `aliases` | list of texts |  |
| `is_encoder` | true or false |  |
| `is_hardware` | true or false |  |
| `max_height` | whole number from 1 |  |
| `max_width` | whole number from 1 |  |
| `name` | text | Such as `c2.qti.avc.decoder`. |
| `types` | list of texts | Such as `video/avc`. |

### contacts

Contacts that the phone has saved. An app reads them with the permission that it needs on a phone. Rows that an app makes itself stay beside them.

| Field of each entry | Value | |
|---|---|---|
| `emails` | list of texts | Live. |
| `name` | text | Live. |
| `numbers` | list of texts | Live. |

### features

`PackageManager` features by name. `true` or a version adds one, `false` takes one away. A feature that BareAPK has no service for is still shown, and its service says that it is switched off.

### files

Files of the phone, added or in place of what is there. Each way to read a path gives the same.

| Field of each entry | Value | |
|---|---|---|
| `file` | text | Path on this computer with the content. Live. |
| `is_missing` | true or false | The path is not there. Live. |
| `mode` | text | Such as `0444`. Live. |
| `modified_at` | whole number | Milliseconds since 1970. Live. |
| `path` | text | Full path on the phone, such as `/sys/class/thermal/thermal_zone0/temp`. Live. |
| `text` | text | The content. Live. |

### graphics

What the graphics card says about itself. The same strings are in `EGL`, `dumpsys SurfaceFlinger` and WebGL.

| Field | Value | |
|---|---|---|
| `egl_extensions` | list of texts | `EGL_EXTENSIONS`, in the same way. |
| `egl_vendor` | text | `EGL_VENDOR`. |
| `egl_version` | text | `EGL_VERSION`. |
| `extensions` | list of texts | `GL_EXTENSIONS`. The app sees those that BareAPK can do. `get_device` lists the others in `not_supported`. |
| `limits` | names with values | Limits by their name, such as `GL_MAX_TEXTURE_SIZE`. The app sees the best that BareAPK can do when a limit is better than that, and `not_supported` names it. |
| `renderer` | text | `GL_RENDERER`, such as `Mali-G715`. |
| `vendor` | text | `GL_VENDOR`, such as `ARM`. |
| `version` | text | `GL_VERSION`. It begins with `OpenGL ES 3.2`, `3.1` or `3.0`. |
| `vulkan.api_version` | text | `apiVersion`, such as `1.3.128`. With a card that has an older one, the app sees that, and `not_supported` names it. |
| `vulkan.device_id` | whole number | `deviceID`. |
| `vulkan.driver_version` | whole number | `driverVersion`. |
| `vulkan.name` | text | `deviceName`, such as `Mali-G715`. Without it, the card has the name of `renderer`. |
| `vulkan.vendor_id` | whole number | `vendorID`. Without it, the one that belongs to `vendor`. |

### identity

Who made the phone and which one it is.

| Field | Value | |
|---|---|---|
| `android_id` | text | `Settings.Secure.ANDROID_ID`, 16 hexadecimal digits. Each app gets its own value made from this one, as on a phone. |
| `board` | text | `Build.BOARD`. Without it: `device`. |
| `bootloader` | text | `Build.BOOTLOADER`. |
| `brand` | text | `Build.BRAND`, such as `google`. |
| `device` | text | `Build.DEVICE`, such as `shiba`. |
| `hardware` | text | `Build.HARDWARE`. Without it: `device`. |
| `manufacturer` | text | `Build.MANUFACTURER`, such as `Google`. |
| `model` | text | `Build.MODEL`, such as `Pixel 8`. |
| `name` | text | The name that the person gave the phone. Settings, Bluetooth and the network use it. Without it: `model`. Live. |
| `platform` | text | `ro.board.platform`, such as `zuma`. |
| `product` | text | `Build.PRODUCT`. Without it: `device`. |
| `radio` | text | `Build.getRadioVersion()`. |
| `serial` | text | Serial number, for those who may read it. Others get `unknown`, as on a phone. |
| `soc_manufacturer` | text | `Build.SOC_MANUFACTURER`. |
| `soc_model` | text | `Build.SOC_MODEL`, such as `Tensor G3`. |

### memory

Working memory and storage.

| Field | Value | |
|---|---|---|
| `available_bytes` | whole number | What is free at rest. Live. |
| `heap_growth_limit_mb` | whole number from 32 | `getMemoryClass()`. |
| `heap_size_mb` | whole number from 32 | `getLargeMemoryClass()`. |
| `is_low_ram` | true or false | `ActivityManager.isLowRamDevice()`. |
| `storage_free_bytes` | whole number | Free space of `/data`. The app can still write only what the computer has room for. Live. |
| `storage_total_bytes` | whole number | Size of `/data`. |
| `total_bytes` | whole number from 536870912 | `MemTotal` and `ActivityManager.MemoryInfo.totalMem`. |

### messages

Text messages that the phone has saved.

| Field of each entry | Value | |
|---|---|---|
| `at` | whole number | Milliseconds since 1970. Live. |
| `is_read` | true or false | Without it: read. Live. |
| `is_sent` | true or false | Sent by the phone. Without it: received. Live. |
| `number` | text | Of the other person. Live. |
| `text` | text | Live. |

### network

What the phone is connected to. The way to the internet stays with `proxy` and `offline`, and the public address comes from there.

| Field | Value | |
|---|---|---|
| `addresses` | list of texts | Local addresses, such as `192.168.1.23/24`. Live. |
| `dns` | list of texts | Live. |
| `gateway` | text | Live. |
| `is_airplane` | true or false | Live. |
| `is_metered` | true or false | Live. |
| `is_vpn` | true or false | Show a VPN. Live. |
| `kind` | `wifi`, `mobile`, `ethernet`, `none` | Live. |
| `mobile.cell.area` | whole number | TAC or LAC. Live. |
| `mobile.cell.channel` | whole number | EARFCN or NRARFCN. Live. |
| `mobile.cell.id` | whole number | Live. |
| `mobile.cell.mcc` | text | Live. |
| `mobile.cell.mnc` | text | Live. |
| `mobile.cell.physical_id` | whole number | PCI. Live. |
| `mobile.is_roaming` | true or false | Live. |
| `mobile.signal_dbm` | whole number from -140 to -40 | Live. |
| `mobile.type` | `2g`, `3g`, `lte`, `5g` | Live. |
| `wifi.bssid` | text | Live. |
| `wifi.frequency_mhz` | whole number from 2400 to 7200 | Live. |
| `wifi.link_mbps` | whole number from 1 | Live. |
| `wifi.mac_address` | text | Of the phone. Apps get `02:00:00:00:00:00`, as on a phone. Live. |
| `wifi.nearby` | list | Other networks for a scan. Live. |
| `wifi.nearby[].bssid` | text | Live. |
| `wifi.nearby[].frequency_mhz` | whole number from 2400 to 7200 | Live. |
| `wifi.nearby[].rssi_dbm` | whole number from -120 to 0 | Live. |
| `wifi.nearby[].ssid` | text | Live. |
| `wifi.rssi_dbm` | whole number from -120 to 0 | Live. |
| `wifi.security` | `open`, `wpa2`, `wpa3` | Live. |
| `wifi.ssid` | text | Live. |
| `wifi.standard` | `n`, `ac`, `ax`, `be` | Live. |

### place

Where the phone is.

| Field | Value | |
|---|---|---|
| `accuracy` | number | Meters. Live. |
| `altitude` | number | Meters above the sea. Live. |
| `bearing` | number from 0 to 360 | Degrees from north. Live. |
| `is_on` | true or false | Location is switched on. Live. |
| `latitude` | number from -90 to 90 | Degrees north. Live. |
| `longitude` | number from -180 to 180 | Degrees east. Live. |
| `providers` | list of `gps`, `network`, `fused` | Without it: all three. Live. |
| `route.points` | list | Live. |
| `route.points[].altitude` | number | Meters above the sea. Live. |
| `route.points[].latitude` | number from -90 to 90 | Degrees north. Live. |
| `route.points[].longitude` | number from -180 to 180 | Degrees east. Live. |
| `route.points[].seconds` | number | Time from the point before it. Live. |
| `route.repeat` | `no`, `again`, `back` | Live. |
| `route.speed` | number | Meters per second between points without `seconds`. Without it: 1.4, a person who walks. Live. |
| `satellites` | whole number from 0 to 60 | Live. |
| `speed` | number | Meters per second. Live. |
| `vertical_accuracy` | number | Meters. Live. |

### processor

The processor that apps see.

| Field | Value | |
|---|---|---|
| `abis` | list of `arm64-v8a`, `armeabi-v7a`, `x86_64`, `x86` | Processor types in the order of the phone. They also decide which libraries of an app run. On a computer with an Intel or AMD processor the code for Arm is translated. |
| `cores` | list | One entry for each core, in order. `/proc/cpuinfo`, `/sys/devices/system/cpu` and `Runtime.availableProcessors()` follow it. |
| `cores[].implementer` | text | Such as `0x41`. |
| `cores[].max_khz` | whole number |  |
| `cores[].min_khz` | whole number |  |
| `cores[].part` | text | Such as `0xd81`. |
| `cores[].revision` | whole number |  |
| `cores[].variant` | text | Such as `0x0`. |
| `features` | list of texts | Names of `Features` in `/proc/cpuinfo`. `getauxval` follows them. Only those that BareAPK can run. Others are an error that names them. |
| `hardware` | text | The line `Hardware` of `/proc/cpuinfo`. Without it the line is absent, as on newer phones. |

### region

Language and time. `locale` and `time_zone` here and beside `device` at the same time are an error.

| Field | Value | |
|---|---|---|
| `font_scale` | number from 0.5 to 3 | Live. |
| `is_24_hour` | true or false | Live. |
| `locale` | text | Such as `de-DE`. Live. |
| `time_zone` | text | Such as `Europe/Berlin`. Live. |

### screen

The screen. With `width`, the app keeps this screen in each window, and its picture is scaled. `width`, `height` and `density` here and beside `device` at the same time are an error.

| Field | Value | |
|---|---|---|
| `brightness` | whole number from 0 to 255 | 0 to 255. Live. |
| `corner_radius` | whole number | Pixels, the same for all four. |
| `cutout.bottom` | whole number |  |
| `cutout.left` | whole number |  |
| `cutout.right` | whole number |  |
| `cutout.top` | whole number |  |
| `density` | whole number from 72 to 1000 | Dots per inch in steps of Android, such as 420. |
| `hdr` | list of `dolby_vision`, `hdr10`, `hlg`, `hdr10_plus` | Types of HDR that the screen shows. |
| `height` | whole number from 120 to 8192 |  |
| `is_on_timeout_ms` | whole number | `screen_off_timeout`. |
| `is_wide_color` | true or false |  |
| `navigation_bar_height` | whole number | Pixels. A height shows the bar, also without `system_bars`. With less than 40 dp it has no buttons, as on a phone that is used with swipes. |
| `refresh_rate` | number from 1 to 240 | The rate in use. The app sees this number, also when the screen of the computer has another one. It must be one of `refresh_rates`. Live. |
| `refresh_rates` | list of numbers | All rates, such as `[60, 120]`. They need `refresh_rate`. |
| `status_bar_height` | whole number | Pixels, with the hole for the camera. A height shows the bar, also without `system_bars`. |
| `width` | whole number from 120 to 8192 | Pixels when the phone is held upright. |
| `x_dpi` | number from 50 to 1200 | Real dots per inch. |
| `y_dpi` | number from 50 to 1200 |  |

### sensors

All sensors, in order. It takes the place of the usual three.

| Field of each entry | Value | |
|---|---|---|
| `is_wake_up` | true or false |  |
| `max_delay_us` | whole number |  |
| `min_delay_us` | whole number |  |
| `name` | text | Such as `LSM6DSV Accelerometer`. |
| `noise` | number | Size of the small changes at rest. Live. |
| `power_ma` | number |  |
| `range` | number |  |
| `resolution` | number |  |
| `type` | text | Such as `android.sensor.accelerometer`. |
| `values` | list of numbers | Values at rest. `tilt` and `set_acceleration` still move accelerometer, gravity and gyroscope. Live. |
| `vendor` | text | Such as `STMicro`. |
| `version` | whole number |  |

### settings

`Settings` by table. A value that another field makes is an error that names that field.

| Field | Value | |
|---|---|---|
| `global` | names with values | Live. |
| `secure` | names with values | Live. |
| `system` | names with values | Live. |

### sim

The SIM card. An app sees each value only with the permission that it needs on a phone.

| Field | Value | |
|---|---|---|
| `country` | text | Two small letters, such as `de`. Live. |
| `iccid` | text | Live. |
| `imei` | list of texts | One for each slot. The check digit must be right. Live. |
| `imsi` | text | Live. |
| `number` | text | Such as `+4915112345678`. Live. |
| `operator` | text | MCC and MNC, such as `26201`. Live. |
| `operator_name` | text | Live. |
| `slots` | whole number from 0 to 2 | Live. |
| `state` | `ready`, `absent`, `pin_required` | Live. |

### web

Web pages in apps. Without these fields all of it comes from `identity`, `build`, `screen`, `region`, `processor` and `graphics`.

| Field | Value | |
|---|---|---|
| `browser_version` | text | Version of the WebView, such as `128.0.6613.88`. |
| `user_agent` | text |  |
