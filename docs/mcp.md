---
title: MCP server
description: Let an AI client start Android apps, look at them and use them.
order: 6
---

An AI client that starts its servers needs one command:

```json
{ "mcpServers": { "bareapk": { "command": "bareapk", "args": ["mcp"] } } }
```

A client that connects over HTTP uses `http://127.0.0.1:47400/mcp` while `bareapk serve` runs, with the header
`Authorization: Bearer <token>`. `bareapk token` prints the token.

The tools are `start_app`, `list_apps`, `stop_app` and every [action](control.md). Each action takes the argument `app`, the id that
`start_app` returned.

`inspect`, `platform`, `license`, `setup`, `cancel_setup` and `forget` need no app. `setup` answers when the download has begun, and the field
`setup` of `platform` tells how far it is.
