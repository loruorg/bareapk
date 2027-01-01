# bareapk-shell

The shell of a device that [BareAPK](https://bareapk.com) runs: `sh` with pipes, redirection, loops and functions, the
file and text commands of Android, and `am`, `pm`, `input`, `settings`, `locksettings`, `dumpsys`, `logcat`, `screencap`, `uiautomator`,
`wm`, `monkey` and `content`. It is a library in Rust without unsafe code. A command reads and writes streams that the
caller gives, so it works behind a request, a network connection or a terminal.

```rust,no_run
use bareapk_shell::{Device, Shell, Streams, User};
use std::sync::Arc;

fn list(device: Arc<dyn Device>) -> i32 {
    let streams = Streams::new(std::io::empty(), std::io::stdout(), std::io::stderr());
    Shell::new(device, User::SHELL).run("ls -l /sdcard | grep Download", streams)
}
```

`Device` is a trait with the parts of a device that the commands need: its kernel, its app, its log and its settings.
