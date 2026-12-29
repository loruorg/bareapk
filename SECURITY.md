# Security

Report a vulnerability with [a private report on GitHub](https://github.com/loruorg/bareapk/security/advisories/new). Do not
open a public issue for it. You get an answer within 7 days.

Only the newest release gets fixes.

## What BareAPK protects, and what it does not

Each app is one process of your user. Its guest paths are mapped to its profile folder, and it cannot name other files of the
host. That mapping is not a sandbox against hostile machine code: a library inside an APK runs in the process and could call
the host directly. Run an APK that you do not trust in a virtual machine or a container.

The HTTP API and the MCP server listen on `127.0.0.1` only and need a token.
