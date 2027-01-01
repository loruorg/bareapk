---
title: Privacy
description: Which servers BareAPK and its browser contact without the app, and what an app sees of your computer.
order: 9
---

BareAPK has no account, no statistics, no crash reports and no check for updates.

| What | Server | What for |
|---|---|---|
| `bareapk setup`, and the method `setup` | `dl.google.com` | the platform files of Android |
| the same, on a computer without a browser | `storage.googleapis.com` | a browser for web pages |

Nothing else contacts a server. What an app sends is up to the app.

## The browser for web pages

Apps can show web pages, and BareAPK draws them with the Chrome, Chromium, Edge or Brave of your computer,
or with the one that `bareapk setup` got ([Web pages in apps](web.md)). By itself, such a browser asks its maker for updates, accounts, dictionaries and more. BareAPK
turns that off, and it refuses what is left: a server of Google, Microsoft or Brave is reached only when a page has asked for it.
The browser also cannot connect to the server of a page before the app has allowed the page.

For that, the browser has one way out, a port on `127.0.0.1` that belongs to the app and has a password. It cannot look up names by
itself.

## Behind a proxy

With a proxy, all TCP connections of the app and its pages go through it, and the proxy looks up the names. Nothing else leaves
the computer: no UDP packets, no search for devices in your network, no direct calls with WebRTC. When you
[change the network](control.md#the-network) of an app that runs, its open connections are cut before the answer comes.

BareAPK looks up one name itself: that of the proxy.
