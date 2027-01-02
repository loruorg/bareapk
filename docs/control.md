---
title: Control an app
description: Selectors, actions, events and errors that every BareAPK interface shares.
order: 3
---

The Rust crate, the language packages, the HTTP API, the MCP server and the C interface can do the same things to an app. They
use the same names: `tap`, `type_text`, `wait_for`. JavaScript and Java write `typeText`, Go and C# write `TypeText`.

## Find a view

A selector describes a view:

| Selector | Finds |
|---|---|
| `text=Save` | the view with exactly this text |
| `text~=save` | a view with this part in its text, in any case |
| `id=save` | the view with the resource name `save`. `id=com.example:id/save` works too |
| `desc=Back` | the content description, which screen readers read |
| `hint=Search` | the hint of an empty text field |
| `class=Button` | the class name, with or without its Java package |
| `class=Button & text=Save` | both at the same time |
| `class=Button & nth=2` | the second view that fits |
| `checked=false` | a switch or box that is off |
| `Save` | the text or the content description |

When several views fit, the first one of the top window counts. Views without a size or beside the screen are never found.

`tap`, `long_press` and `wait_for` wait up to 5 seconds until the view is there, and then until it stands still, for example
while a menu opens. A view that never does is taken where it is after a second. `find` looks once and returns a list.
`view_tree` returns every view on the screen with its state and its bounds.

Some toolkits paint their widgets by themselves, for example Flutter. They describe them only while assistive technology is on.
The first look at the views of such an app switches that on. It goes off 10 seconds after the last look.

## Points

`tap_at`, `long_press_at`, `swipe`, `pinch` and `scroll` take pixels of the screen as the app is held now. A pixel of a screenshot
is a pixel of the screen.

## Screens that an app protects

An app can keep a screen out of pictures with `FLAG_SECURE`, for example one with a password: `screencap`, `screenrecord` and tests in
the app then get black as on a phone, while the window and `screenshot` show it to you, and `info` says `is_secure`.

## Actions

| Action | Arguments |
|---|---|
| `info`, `stats` | |
| `screenshot` | |
| `icon` | `size` in pixels, `shortcut`: the ID of a shortcut, or nothing for the app. The result is a PNG |
| `view_tree`, `find` | `selector` for `find` |
| `wait_for` | `selector`, `timeout_ms` |
| `wait_for_idle` | `quiet_ms`, `timeout_ms` |
| `tap`, `long_press` | `selector`, `timeout_ms` |
| `tap_at`, `long_press_at` | `x`, `y` |
| `swipe` | `from`, `to`, `duration_ms` |
| `pinch` | `center`, `start_distance`, `end_distance`, `duration_ms` |
| `scroll` | `x`, `y`, `dx`, `dy` |
| `press_key` | `key`: `back`, `home`, `power`, `enter`, a letter, a digit or a number of `KeyEvent` |
| `type_text` | `text`, `selector`. A new line does what the Enter key of the field does, such as a search |
| `open_url` | `url` |
| `send_intent` | `kind`, `action`, `data`, `mime_type`, `component`, `categories`, `flags`, `extras` |
| `rotate`, `resize`, `set_theme`, `set_locale` | `orientation`, or `width`, `height`, `density`, or `dark`, or `locale` |
| `tilt` | `right`, `forward`: how many degrees the right side and the upper side of the screen go down. Without numbers the device lies flat |
| `set_acceleration` | `x`, `y`, `z` in meters per second squared, in the directions of the device |
| `set_network` | `online`, `proxy` |
| `set_location`, `set_battery` | `latitude`, `longitude`, `altitude`, or `percent`, `charging` |
| `set_device`, `get_device` | `device`: the fields of the phone that change |
| `set_permission` | `permission`, `granted` |
| `get_clipboard`, `set_clipboard` | `text` |
| `notifications` | |
| `tap_notification` | `id`, `tag`, `action`: the label of a button, or nothing for the notification itself |
| `dismiss_notification` | `id`, `tag` |
| `shortcuts` | |
| `open_shortcut` | `id` |
| `answer_install` | `number`, `error` |
| `logs` | `level`, `limit` |
| `shell` | `command` |
| `pause`, `resume` | |
| `show_window` | `activation_token` |

`bareapk actions` prints the JSON schema of each one.

## The network

`set_network` changes the network of an app that runs:

| Arguments | The app |
|---|---|
| `online`: true | uses the network of your computer |
| `online`: true, `proxy`: `socks5://user:password@host:1080` or `http://...` | uses the proxy for every connection |
| `online`: false | is offline |

A change cuts all open connections, as a phone does that leaves its Wi-Fi: sockets of the app fail with `ECONNABORTED`, and
downloads and WebSockets of web pages end. Pages stay open. Connections inside of the app, such as those to its own server on
`localhost`, go on. When the answer has come, nothing uses the old network any more. After an error, web pages have no network until
the next `set_network`.

## Without an app

Six more requests need no running app. The language packages have them as methods of the runtime, and `bareapk_call` does them in C.

| Method | Arguments | Result |
|---|---|---|
| `inspect` | `apk`, `splits`, `icon_size` | what the file is: `package`, `label`, `version_name`, `version_code`, `min_sdk`, `target_sdk`, `abis`, `permissions`, `main_activity`, `icon`, `signers`, `lineage` and `signature_error` |
| `platform` | `abi` | whether apps can start: `installed`, `api`, `abis`, `reason`, `message`, `download_size`, `setup` and `browser` |
| `license` | | `id` and `text` of Google's license, with the terms of the browser when `setup` would get one |
| `setup` | `accept_license`, `abi`, `browser` | the same as `platform`, at the end |
| `cancel_setup` | | `cancelled`: whether there was a setup |
| `forget` | `apk` | `forgotten`: whether there was something |

`inspect` reads the file and starts nothing. With `icon_size` it also draws the icon from the resources: pictures, vector graphics and
adaptive icons. The result is a PNG with that many pixels on each side, in Base64 in JSON. An icon that needs code of the app or its
theme is left out. The action `icon` has every icon of a running app. `bareapk info app.apk --json --icon 192` prints the same.

`signers` has the SHA-256 of each signing certificate, and `lineage` those that the maker used before, oldest first. An update is from
the same maker when it has the signers of the installed version, or when all of these are in its `lineage`. BareAPK checks that nobody
has changed the file since. If the signature is not valid, `signers` is empty and `signature_error` has the reason.

BareAPK keeps what it has made out of an APK, such as machine code, so that the next start is faster. When the user removes an app,
call `forget` with the path that you started it with. The file can be gone already. The data of the app stays in its profiles. While
the app runs, `forget` fails with `invalid_request`. Without `forget`, these files go when nobody has started the app for 30 days.

## Set up Android from your program

Apps need the platform files of Android, which Google licenses. A program can ask for them in its own window:

1. `platform` tells whether they are there. If `installed` is false, `reason` is `missing`, `incomplete`, `outdated` or `missing_abi`,
   and `download_size` has the bytes to download. On a Mac it also counts Vulkan for games, 5 MB from GitHub, while that is missing.
   Apps start without it, so `installed` does not depend on it.
2. Show the text of `license`.
3. When the user agrees, call `setup` with `accept_license` as true.

`setup` takes some minutes and sends events:

| Event | Fields |
|---|---|
| `waiting` | another setup runs on this computer, and this one goes on after it |
| `download` | `done` and `total` in bytes, for all packages together |
| `interrupted` | `seconds`: the network does not work now, and the download goes on where it was after this time |
| `verify` | `done` and `total` in bytes |
| `unpack` | `name`, `done`, `total`: the part of the package that is read, or `browser` |
| `prepare` | |
| `finished` | `warning`, when apps will start slower than they could, show no web pages, or when some will not run |

`cancel_setup` stops it, also while it waits for the network. When the network stays away for more than a minute, `setup` fails. In both
cases the next `setup` goes on with the download.

An app with machine code for only `x86_64` or `armeabi-v7a` fails with `missing_abi`. Give the `abi` of that error to `platform` and
`setup`, which then adds the libraries for it.

Apps with web pages also need [a browser](web.md). `browser` in the answer of `platform` tells about it:

| Field | Meaning |
|---|---|
| `installed` | whether there is one |
| `own` | whether `setup` got it |
| `version`, `path` | of the browser, or null |
| `reason` | `missing`: `setup` gets one. `outdated`: the one of an earlier `setup` still works, and `setup` gets a newer one. `unsupported`: only the user can install one. Otherwise null |
| `message` | the same for people |
| `download_size` | bytes that `setup` downloads for it. The field with this name beside `browser` does not count it |
| `terms` | address of Google's terms for it, which are also in the `text` of `license` |

`setup` gets only what is missing, so a user who has the platform files already waits only for the browser. With `browser` as false it
gets none. When the browser or Vulkan fails and the platform files are right, `setup` ends with a `warning`.

`bareapk setup --json --accept-license` prints the same events as lines of JSON. When it fails, the last line is
`{"event": "failed", "error": {"kind": "...", "message": "..."}}`.

## Home screen

The key `home` leaves the app and opens a home screen. It shows the icon of the app, its shortcuts, notifications, widgets, tiles for the
quick settings and accessibility services, so you can use each of them like any other view. An app without an activity for a
launcher starts there. If the app is a launcher, `home` opens the app.

The key `power` turns the screen off, and the app stops as on a phone. The next key or touch turns it on again.

The app has the whole screen. Start it with `system_bars` to get the bars of a phone: the time, the network and the battery above,
and the buttons for back and home below.

## Contacts, messages and calendar

They belong to the profile and are empty at first, except for one calendar. The option [`device`](device.md) can fill them. A
person enters contacts and events on the home screen, below `On this device`, and an app can open the same screens. A script can use
the command `content` of the action `shell`:

```sh
content insert --uri content://com.android.calendar/events --bind calendar_id:i:1 --bind title:s:Lunch \
  --bind dtstart:l:1767265200000 --bind dtend:l:1767268800000 --bind eventTimezone:s:Europe/Berlin
```

Below the same heading is `Files` when the app has a `DocumentsProvider`. It shows the files that the app offers to others, such as those of a server.

A person needs a row in `content://com.android.contacts/raw_contacts` and one in `content://com.android.contacts/data` for each
name and number.

## Events

An app tells what happens: `started`, `first_frame`, `activity`, `log`, `toast`, `notifications`, `shortcuts`, `open_url`,
`open_ports`, `install_app`, `resized`, `window`, `not_responding`, `needs` and `ended`. The last one says why: `stopped`, `finished` with an
exit code, or `crashed` with a stack trace.

`open_url` has an address for another program, such as a page for signing in. An app with a window opens it in the browser of this
computer, without one your program does. The activity pauses until the next input, or until a link comes back: give the last address of
the page to the app with `open_url`.

`needs` comes once for each thing that an app needs and that is not here, so a part of the app does not work. `what` names it, and
`message` tells people what they can do:

| `what` | Meaning |
|---|---|
| `browser` | the app shows web pages, and this computer has no browser for them. Call `setup` and start the app again |
| `google_services` | the app uses the services that Google adds to Android. Nobody can add them here |
| `play_integrity` | the app asks Google if this is a certified phone, also in the older form SafetyNet. It is none |
| `key_attestation` | the app wants a proof that a key is in the hardware of a phone. There is no such hardware |
| `other_app` | the app opens another app of the phone, which is only an entry in `device.apps`. `package` names it |

`window` has a `state`: `shown` when the window appears or comes back, `minimized`, and `closed` before the app ends. A Wayland
compositor does not tell a program that its window is minimized. `show_window` restores the window and brings it to the front. It
fails with `unsupported` when the app runs without a window, and when the system keeps another window in front.

A Wayland compositor lets a window take the place of another one only with an `activation_token`. Your program gets one for its own
window from the protocol `xdg-activation`. Without it most compositors only mark the window. The other systems need no token.

`shortcuts` comes when the app offers other shortcuts than before, such as a chat or a new note. A phone shows them when a person
presses the icon of the app. `shortcuts` lists them with `id`, `label` and `long_label`, and `open_shortcut` opens one. BareAPK keeps
them in the profile, so a menu of your own program can start the app with one: `bareapk run --shortcut ID app.apk`.

`install_app` comes when the app installs another app and a person has agreed. It has a `number`, the `package`, its `label` and the
`files`: the base APK first, then its split APKs. A session runs one app, so start another session with these files, or do with them what
you want. Then answer with `answer_install` and the number. With an `error`, the first app hears that the installation failed.
`bareapk run` opens the other app by itself.

## An app in a window

Start with `window` and the app has a window on this computer. You can still control it. The size of the screen follows the
window. More options of the start change the window:

| Option | Meaning |
|---|---|
| `title` | the title of the window in place of the name of the app, for example for a second copy of it. Task bars on Linux and Windows show it too |
| `fixed_screen` | the screen keeps `width`, `height` and `density`, and the window scales the picture |
| `follow_theme` | the app changes between light and dark together with this computer |
| `host_notifications` | the notifications of the app come as notifications of this computer |

## Servers of an app

When an app runs a server for its network, programs on this computer reach it on 127.0.0.1. Start the app with `open_ports` (in
the program `--open-ports`) to change that:

| Value | Who reaches the server |
|---|---|
| `off` | only the app itself |
| `computer` | programs on this computer. This is the default |
| `network` | all computers in your network, as on a phone. Windows and macOS can ask you to allow it |

The server gets the port that the app asked for. If another program or another app has it, the server gets a free one. The
event `open_ports` and the field `open_ports` in the answer of `info` have the pairs:
`[{"app": 8080, "computer": 53124}]`.

## Errors

| Kind | Meaning |
|---|---|
| `invalid_request` | an argument has a wrong name or value |
| `not_found` | there is no such app, action or file |
| `missing_abi` | the app has machine code only for a processor type whose libraries are not installed. The field `abi` names it, and `bareapk setup --abi TYPE` gets them |
| `needs_restart` | a field of `device` can only change with the next start of the app. The message names it |
| `timeout` | the view did not come, or the app did not become quiet |
| `unsupported` | BareAPK cannot do this yet, or the app is not for this device |
| `setup_needed` | the Android platform files are missing, incomplete, or from an older BareAPK. `bareapk setup` makes them |
| `ended` | the app has ended. The message has the stack trace of a crash |
| `internal` | a mistake in BareAPK. Please [report it](https://github.com/loruorg/bareapk/issues) |

## Profiles

A profile is the data folder of an app. Two runs with the same profile continue where the last one stopped. Two profiles of one
app do not see each other, so you can run one app many times at once:

```sh
bareapk run chat.apk --profile anna
bareapk run chat.apk --profile ben
```

Without a name, the profile is `default`. So give each copy a name when several run at once: `profile="copy-1"` in Python,
`{ profile: "copy-1" }` in JavaScript.

One session at a time uses a profile. While it runs, another start with this profile fails after 2 seconds with `invalid_request` and
the text `this profile is in use by another session`. When the first session is ending already, the start waits up to 12 seconds until it
has saved everything. After a crash or a kill the profile is free at once.

The first starts of an app leave files that make the next ones faster, and all profiles use them. When your program installs an
app now and opens it later, make these files at once:

```sh
bareapk prepare chat.apk
```

In Rust this is `runtime.app("chat.apk").prepare()`. It runs the app up to three times for some seconds, without a window and a
network, in profiles that it deletes afterwards. Leave the APK where it is: a copy at another place counts as another app.
