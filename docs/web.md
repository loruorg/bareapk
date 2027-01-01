---
title: Web pages in apps
description: Which browser BareAPK uses for a WebView, what it keeps, and what happens without one.
order: 8
---

Many apps show web pages inside of their own screen, in a `WebView`. BareAPK draws simple pages itself: help, licenses and
other pages from the app that have no script. For all other pages it uses a browser that is installed on your computer:

- Google Chrome
- Chromium
- Microsoft Edge
- Brave

Their beta and developer versions work too. Firefox, Safari and browsers in a Flatpak do not.

A computer that has none of the four gets Chrome for Testing from `bareapk setup`. It is a browser of Google for programs, about
200 MB to download and 400 MB on the disk. It lies in the folder of BareAPK, all apps share it, and it never updates itself:
`bareapk setup` gets a newer one after an update of BareAPK. It starts with the same switches against updates and reports as an
installed browser. `bareapk setup --browser` gets it later, and `bareapk setup --no-browser` leaves it out.

Ubuntu gives only installed browsers the rights that they need to keep a web page apart from your files. BareAPK does not run
one without that protection, so there you install a browser yourself, for example with `sudo snap install chromium`.

The browser has no window. It starts with the first page that needs it, which takes about half a second, and ends 10 seconds
after the last such page is closed, or with the app. At the home screen a page rests as on a phone, and `pause` stops the browser
too. When `stop` returns, no process of it is left. It needs about 400 MB of
memory while it runs. It draws WebGL with your graphics card, and with `--software-graphics` on the processor.

## Your data

BareAPK never opens your own browser profile. The pages of an app cannot see your logins, cookies or extensions. Their cookies and
files are in the profile of the app, in the folder `web`. When you delete the profile or the data of the app, they are gone
too. A snap may not use that folder, so with the Chromium snap of Ubuntu the files of pages are in
`~/snap/chromium/common/bareapk`. BareAPK removes those of a deleted profile when the next app shows a page.

Pages use the network settings of the app, also when these change while a page is open. With `--proxy` everything of a page goes
through the proxy, which also looks up the names. Without a network, pages load nothing. An app without the `INTERNET`
permission gets no page from the network. [Privacy](privacy.md) says which servers the browser contacts by itself.

## Servers of an app

Some apps serve their pages from a server of their own on `localhost`. The port exists only inside of the app, and its pages
reach it.

## What a page sees

A page sees the device of the app: its screen and how it is turned, language, time zone, battery, kind of network and movement
(`tilt`). Workers of the page say the same, and so do the headers of its requests. The number of processors and the graphics card
of WebGL are those of your computer, if [`device`](device.md) does not say something else.

## Without a browser

BareAPK shows each page as well as it can, but scripts do not run. A game, or a page from the network, shows one sentence in place of
an empty window: "This page needs a browser." An app that you opened with `bareapk run` also names the command that gets one.
The log says more:

```text
W/chromium: this computer has no browser, so https://example.com may look wrong: the page has scripts
```

A program that [controls the app](control.md#events) gets the event `needs`.

## Control a page

The parts of a page are in the view tree, so the same selectors work for them. A screenshot after that shows the page at least
as new as the view tree said, also when the browser needs a while to draw it. A link is found by its text, a field by its `id`
or its placeholder:

```text
text=Sign in
hint=Email
```

When the app is debuggable, or calls `WebView.setWebContentsDebuggingEnabled(true)`, tools that speak the DevTools protocol reach
its pages through [`adb`](adb.md):

```sh
adb forward tcp:9222 localabstract:webview_devtools_remote_$(adb shell pidof com.example.notes)
curl http://127.0.0.1:9222/json/list
```

## Differences from a phone

On Linux, pages have the fonts of Android and no others. With the Chromium snap of Ubuntu, and on macOS and Windows, they have the fonts of
the computer, so lines can end at other places.

A page sees the version of the browser on your computer. On a phone it sees the version of its WebView.

These parts of a `WebView` do less than on a phone:

- `pauseTimers`: the timers of a page go on. In a page that is not on the screen, they run once in a second.
- `LOAD_CACHE_ELSE_NETWORK` and `LOAD_CACHE_ONLY`: the browser uses its cache only as the server allows it.
- WebRTC: calls work only over a TURN server with TCP. Direct packets would go around the proxy of the app, and a page could read
  the addresses of your computer.
- Links to other programs, such as `mailto:`: on macOS and Windows, a script in a page without an address (`loadData`) can open the
  mail program of your computer, and then the page takes no taps until it is loaded again. Links that a person taps go to the app.
- `onReceivedClientCertRequest`: it is never called. A server that wants a certificate from the app gets none.
