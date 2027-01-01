# bareapk-adb

The device side of the Android Debug Bridge for [BareAPK](https://bareapk.com). A session listens on a port of this
computer, and the `adb` program, Android Studio and other tools use it like a phone: `adb connect`, `shell`, `logcat`,
`push`, `pull`, `sync`, `forward`, `reverse`, `exec-out` and `root`.

At an odd port from 5555 to 5585 `adb` finds the session by itself, as an emulator, and `adb emu` sets its sensors and location.

Only keys that the server knows may connect. By default these are the keys of the current user in `~/.android`, so `adb`
works at once for this user and for nobody else.

```rust,no_run
use bareapk_adb::{Keys, Server};
use bareapk_shell::Device;
use std::sync::Arc;

fn listen(device: Arc<dyn Device>) -> std::io::Result<Server> {
    let any_port = std::net::SocketAddr::from(([127, 0, 0, 1], 0));
    let server = Server::start(any_port, Keys::of_user(), device)?;
    println!("adb connect {}", server.address());
    Ok(server)
}
```
