//! A session with one private folder, one shared folder and one read-only folder on the host.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use bareapk_os::{HostFolder, Mount, Os, OsConfig};

pub struct Session {
    pub os: Arc<Os>,
    pub dir: PathBuf,
}

impl std::ops::Deref for Session {
    type Target = Arc<Os>;
    fn deref(&self) -> &Arc<Os> {
        &self.os
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub const APP: &str = "/data/data/org.example";

pub fn config(dir: &std::path::Path) -> OsConfig {
    let mut c = OsConfig::default();
    let uid = c.identity.uid;
    for d in ["data", "card", "system", "tmp"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    std::fs::write(dir.join("system/fixed.txt"), "platform").unwrap();
    c.mounts.push(Mount::host(APP, HostFolder::private(dir.join("data"), uid)));
    c.mounts.push(Mount::host("/storage/emulated/0", HostFolder::shared(dir.join("card"), uid)));
    c.mounts.push(Mount::host("/system/etc", HostFolder::read_only(dir.join("system"))));
    c.temp_dir = dir.join("tmp");
    c
}

pub fn session() -> Session {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("bareapk-os-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let os = Os::new(config(&dir)).unwrap();
    Session { os, dir }
}
