# BareAPK

Runs Android apps as normal programs on macOS, Windows and Linux. Pure Rust. Read `docs/architecture.md` before you change
code. It has the decisions that all crates share.

## Rules

- All code is Rust. No C, C++ or Java in a build. No dependency that compiles C (check `cargo xtask no-c`). Fixtures in
  `tests/fixtures` may be Java or C.
- Portable path first. Each fast path (JIT, SIMD, direct execution) has a portable equal, and a test that compares them.
  Never write code that only works on one system or one processor without the other path.
- Never commit platform files, APKs, DEX files of others, or anything from Google's packages.
- Do not weaken a test to make it pass. Expect what an Android phone does.
- A missing native or service method is reported by name, never ignored in silence.
- `unsafe` blocks have a `// SAFETY:` comment. Crates that need none have `#![forbid(unsafe_code)]`.
- Library code never panics on bad input (APK, DEX, image, network). It returns an error that names the problem.
- One subject per file. Split a file before it has 1000 lines.
- Each repeated run of an app (a loop, a bench, a memory or profile run) starts it with `--offline`. Only a test of the network
  uses the network, once, because the servers belong to others.
- Behaviour that comes from Android source code is allowed (Apache-2.0). When you port a part, add it to `NOTICE`.

## Checks

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
```

Tests that need the platform image read `BAREAPK_IMAGE` and are skipped, with a message, when it is not set.

## Layout

`crates/` engine and program, `bindings/` other languages, `site/` bareapk.com, `docs/` documentation (the site shows it),
`tests/fixtures/` small apps, `tests/desk/` eyes and hands for windows, `xtask/` developer commands
(`cargo xtask --help`).
