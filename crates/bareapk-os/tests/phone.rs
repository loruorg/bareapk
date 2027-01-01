//! What the kernel says when it has a phone in place of the computer.

mod common;

use std::sync::Arc;

use bareapk_os::abi::O_RDONLY;
use bareapk_os::{Core, Errno, Hardware, Os};
use common::{APP, config};

const GB: u64 = 1 << 30;

#[derive(Debug)]
struct Given {
    memory: Option<u64>,
    available: Option<u64>,
    storage: Option<u64>,
}

impl Hardware for Given {
    fn core_count(&self) -> Option<usize> {
        Some(9)
    }
    fn core(&self, _number: usize) -> Core {
        Core::default()
    }
    fn serial(&self) -> Option<String> {
        None
    }
    fn processor(&self) -> Option<String> {
        None
    }
    fn features(&self) -> Option<Vec<String>> {
        None
    }
    fn total_ram(&self) -> Option<u64> {
        self.memory
    }
    fn available_ram(&self) -> Option<u64> {
        self.available
    }
    fn total_storage(&self) -> Option<u64> {
        self.storage
    }
    fn free_storage(&self) -> Option<u64> {
        None
    }
}

fn with(name: &str, phone: Given, test: impl FnOnce(&Arc<Os>)) {
    let dir = std::env::temp_dir().join(format!("bareapk-os-phone-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut config = config(&dir);
    config.hardware = Some(Arc::new(phone));
    config.process_name = "org.example.clock.long".to_owned();
    test(&Os::new(config).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
}

fn read(os: &Os, path: &str) -> String {
    let fd = os.open(path, O_RDONLY, 0).unwrap();
    let mut text = vec![0; 4096];
    let n = os.read(fd, &mut text).unwrap();
    os.close(fd).unwrap();
    String::from_utf8_lossy(&text[..n]).into_owned()
}

#[test]
fn memory_and_disks_are_those_of_the_phone() {
    with("full", Given { memory: Some(8 * GB), available: None, storage: Some(128 * GB) }, |os| {
        let s = os.sysinfo();
        assert_eq!((s.total_ram, s.available_ram, s.free_ram), (8 * GB, 4 * GB, GB / 2));
        assert_eq!((s.total_swap, s.free_swap), (4 * GB, 3 * GB));
        let data = os.statfs(APP).unwrap();
        assert_eq!(data.blocks * data.bsize, 128 * GB);
        let system = os.statfs("/system/etc").unwrap();
        assert_eq!((system.blocks * system.bsize, system.bfree, system.bavail), (GB, 0, 0));
        assert_eq!(os.statfs("/proc").unwrap().blocks, 0);
    });
}

#[test]
fn what_is_available_fits_in_the_memory() {
    with("small", Given { memory: Some(GB), available: Some(900 * GB), storage: None }, |os| {
        let s = os.sysinfo();
        assert_eq!((s.total_ram, s.available_ram, s.free_ram), (GB, GB, GB / 8));
    });
    with("odd", Given { memory: Some(GB + 5000), available: None, storage: None }, |os| {
        let s = os.sysinfo();
        assert_eq!((s.total_ram, s.available_ram, s.total_swap), (GB + 4096, GB / 2, GB / 2));
        assert!(
            read(os, "/proc/meminfo").starts_with(&format!("MemTotal:       {:8} kB", (GB + 4096) >> 10))
        );
    });
    // The memory of the computer is the limit when the phone does not say how much it has.
    with("none", Given { memory: None, available: Some(u64::MAX), storage: None }, |os| {
        let s = os.sysinfo();
        assert_eq!(s.available_ram, s.total_ram);
    });
}

#[test]
fn a_process_has_its_name_and_its_context() {
    with("names", Given { memory: None, available: None, storage: None }, |os| {
        assert_eq!(read(os, "/proc/self/comm"), "mple.clock.long\n");
        assert!(read(os, "/proc/self/attr/current").starts_with("u:r:untrusted_app:s0:c"));
        assert_eq!(os.open("/proc/loadavg", O_RDONLY, 0), Err(Errno::EACCES));
        os.name_process("short");
        assert_eq!(read(os, "/proc/self/comm"), "short\n");
    });
}
