---
title: Web pages in apps
description: Which browser BareAPK uses for a WebView, what it keeps, and what happens without one.
order: 8
---

Many apps show web pages inside of their own screen, in a `WebView`. BareAPK draws simple pages itself: help, licences and
other pages from the app that have no script. For all other pages it uses a browser that is installed on your computer:

- Google Chrome
- Chromium
- Microsoft Edge
- Brave

Firefox and Safari do not work for this.

The browser has no window. It starts with the first page that needs it, which takes about half a second, and ends 10 seconds
after the last such page is closed, or with the app. When `stop` returns, no process of it is left. It needs about 400 MB of
memory while it runs.

## Your data

BareAPK never opens your own browser profile. The pages of an app cannot see your logins, cookies or extensions. Their cookies and
files are in the profile of the app, in the folder `web`. When you delete the profile or the data of the app, they are gone
too. A snap may not use that folder, so with the Chromium snap of Ubuntu the files of pages are in
`~/snap/chromium/common/bareapk`. BareAPK removes those of a deleted profile when the next app shows a page.

Pages use the network settings of the app. With `--proxy` they go through the proxy, and without a network they load nothing.
An app without the `INTERNET` permission gets no page from the network. The browser loads only what pages ask for: BareAPK
turns off its own requests for updates, accounts and the time.

## Servers of an app

Some apps serve their pages from a server of their own on `localhost`. The port exists only inside of the app, and its pages
reach it.

## Without a browser

BareAPK shows each page as well as it can, but scripts do not run. The log says so:

```text
W/chromium: this computer has no browser, so https://example.com may look wrong: the page has scripts
```

## Control a page

The parts of a page are in the view tree, so the same selectors work for them. A link is found by its text, a field by its `id`
or its placeholder:

```text
text=Sign in
hint=Email
```

## Differences from a phone

On Linux, pages have the fonts of Android. With the Chromium snap of Ubuntu, and on macOS and Windows, they have the fonts of
the computer, so lines can end at other places.

A page sees the version of the browser on your computer. On a phone it sees the version of its WebView.

These parts of a `WebView` do less than on a phone:

- `pauseTimers`: the timers of a page go on. In a page that is not on the screen, they run once in a second.
- `LOAD_CACHE_ELSE_NETWORK` and `LOAD_CACHE_ONLY`: the browser uses its cache only as the server allows it.
- `onReceivedClientCertRequest`: it is never called. A server that wants a certificate from the app gets none.
