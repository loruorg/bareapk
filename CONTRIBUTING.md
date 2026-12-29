# Contributing

The most useful report is an app that does not work: its name, where to get it, your system, and the output of
`bareapk run app.apk --log warn`.

## Build

Install [Rust](https://rustup.rs). There is nothing else to install: the build has no C code.

```sh
cargo build --release -p bareapk
cargo test --workspace --all-features
```

Tests that run the Android framework need the platform files. `target/release/bareapk setup` downloads them once. Then set
`BAREAPK_IMAGE` to the folder that it prints.

## Change something

Read [docs/architecture.md](docs/architecture.md) and the rules in [AGENTS.md](AGENTS.md). Then:

- Add a test that fails without your change. Expect what an Android phone does.
- Run the checks in `AGENTS.md`. They must pass without warnings.
- Commit messages have one line: `fix: the summary`, with a type of `feat`, `fix`, `refactor`, `perf`, `test`, `docs`, `chore`, `ci`
  or `build`.

Contributions are under the [Apache License 2.0](LICENSE).
