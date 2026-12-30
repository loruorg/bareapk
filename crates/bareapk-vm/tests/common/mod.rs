//! What tests need to start a runtime.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use bareapk_os::{HostFolder, Mount, Os, OsConfig};
use bareapk_vm::{Env, Ref, Registry};

/// Collects what a program prints.
#[derive(Clone, Default)]
pub struct Printed(pub Arc<Mutex<Vec<u8>>>);

impl Printed {
    #[allow(dead_code)]
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

impl Write for Printed {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The Linux of a runtime with a folder of the host at `/data/app/test`.
pub fn session(image: &Path, programs: &Path, out: &Printed) -> Result<Arc<Os>, bareapk_os::Errno> {
    let mut config = OsConfig::default();
    for (at, path) in [
        ("/system/etc", image.join("etc")),
        ("/system/framework", image.join("framework")),
        ("/apex/com.android.i18n/etc/icu", image.join("icu")),
        ("/apex/com.android.tzdata/etc/tz", image.join("tz/tz")),
        ("/apex/com.android.tzdata/etc/icu", image.join("tz/icu")),
        ("/data/app/test", programs.into()),
    ] {
        config.mounts.push(Mount::host(at, HostFolder::read_only(path)));
    }
    let os = Os::new(config)?;
    os.open_stream(Some(Box::new(std::io::empty())), None, "stdin")?;
    os.open_stream(None, Some(Box::new(out.clone())), "stdout")?;
    os.open_stream(None, Some(Box::new(out.clone())), "stderr")?;
    Ok(os)
}

/// The natives of the runtime.
pub fn registry() -> Registry {
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    // The core libraries use these parts of the framework, whose natives are in another crate.
    registry
        .class("android/os/SystemClock")
        .method("elapsedRealtimeNanos", "()J", |env: &Env| env.vm().os().monotonic_nanos());
    registry.class("android/util/StatsLog").method(
        "writeImpl",
        "([BII)V",
        |_: &Env, _: Ref, _: i32, _: i32| {},
    );
    registry
}
