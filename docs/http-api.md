---
title: HTTP API
description: Start and control Android apps with HTTP requests on your own computer.
order: 5
---

```sh
bareapk serve
```

The server listens on `127.0.0.1:47400`. `--port` changes the port. Ctrl+C stops the server and every app that it started.

Each request except `GET /v1/health` needs the token that `bareapk token` prints:

```sh
curl -H "Authorization: Bearer $(bareapk token)" http://127.0.0.1:47400/v1/apps
```

A request from a web page is refused, also with the token.

| Request | Body | Answer |
|---|---|---|
| `GET /v1/health` | | `{"ok": true, "version": "..."}` |
| `POST /v1/apps` | `{"apk": "/path/notes.apk", "profile": "work"}` | `201` and the app with its `id` |
| `GET /v1/apps` | | the running apps |
| `GET /v1/apps/{id}` | | one app |
| `DELETE /v1/apps/{id}` | | `204` |
| `POST /v1/apps/{id}/{action}` | the arguments of the [action](control.md) | its result. `screenshot` and `icon` return `image/png`. The header `is-secure` is `true` for a [screen that the app keeps out of pictures](control.md#screens-that-an-app-protects) |
| `GET /v1/apps/{id}/events` | | events as server-sent events, until the app ends |
| `GET /v1/actions` | | all actions with JSON schemas |
| `POST /v1/{method}` | the arguments of `inspect`, `platform`, `license`, `setup`, `cancel_setup` or `forget` | its result, as [Control an app](control.md#without-an-app) describes |

`POST /v1/apps` also takes `width`, `height`, `density`, `locale`, `time_zone`, `dark`, `system_bars`, `proxy`, `offline`,
`open_ports`, `activity`, `window`, `title`, `fixed_screen`, `follow_theme`, `host_notifications`, `software_graphics` and `splits`.
`bareapk actions` prints what each one does.

`POST /v1/setup` answers with server-sent events until the setup is done, and ends the setup when you close the connection. If it
fails after its first event, the last event is `failed` with the `error`.

An error has the form `{"error": {"kind": "timeout", "message": "..."}}` with a fitting status.
