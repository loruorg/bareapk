//! What a phone says of its processor, its memory and its storage. Without one, the kernel tells what the computer has.

use std::sync::Arc;

use crate::{Os, StatFs};

/// A core of the processor. What is `None` is that of a usual core.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Core {
    /// Who made it, in the form of `/proc/cpuinfo`, such as `0x41`.
    pub implementer: Option<String>,
    /// Which one it is, such as `0xd81`.
    pub part: Option<String>,
    /// Its variant, such as `0x1`.
    pub variant: Option<String>,
    /// Its revision.
    pub revision: Option<u64>,
    /// Its lowest speed in kHz.
    pub min_khz: Option<u64>,
    /// Its highest speed in kHz.
    pub max_khz: Option<u64>,
}

/// The phone behind a kernel. The kernel asks in the moment of each question, so an answer can change. `None` stands for what the
/// computer has.
pub trait Hardware: std::fmt::Debug + Send + Sync {
    /// How many cores the processor has.
    fn core_count(&self) -> Option<usize>;
    /// One of them.
    fn core(&self, number: usize) -> Core;
    /// Its serial number. Only the system and the command line read it.
    fn serial(&self) -> Option<String>;
    /// The line `Hardware` of `/proc/cpuinfo`.
    fn processor(&self) -> Option<String>;
    /// How often its clock for programs ticks in a second, which each maker decides.
    fn timer_hz(&self) -> Option<u64> {
        None
    }
    /// What the processor can do, by the names of `/proc/cpuinfo`.
    fn features(&self) -> Option<Vec<String>>;
    /// All memory, in bytes.
    fn total_ram(&self) -> Option<u64>;
    /// Memory that an app can still get, in bytes.
    fn available_ram(&self) -> Option<u64>;
    /// The size of the disk for data, in bytes.
    fn total_storage(&self) -> Option<u64>;
    /// What is free on it.
    fn free_storage(&self) -> Option<u64>;
}

/// The speed of a core that says nothing of it, in kHz.
const SLOWEST: u64 = 300_000;
const FASTEST: u64 = 2_800_000;
/// The disk of the system. It is full, because nobody writes there.
const SYSTEM: u64 = 1 << 30;
/// As many files as it has.
const OF_SYSTEM: u64 = 3400;
/// The clock of most phones, in hertz.
const USUAL_TIMER: u64 = 19_200_000;
/// Folders on the disk for data.
const DATA: [&str; 4] = ["/data", "/storage", "/sdcard", "/mnt"];

impl Os {
    /// The phone, if the session has one.
    pub fn hardware(&self) -> Option<&dyn Hardware> {
        self.hardware.get().map(|phone| &**phone)
    }

    /// Gives all processes of the session a phone that is not known at the start. The first one stays.
    pub fn set_hardware(&self, phone: Arc<dyn Hardware>) {
        let _ = self.hardware.set(phone);
    }

    pub(crate) fn core(&self, number: usize) -> Core {
        self.hardware().map(|phone| phone.core(number)).unwrap_or_default()
    }

    /// The lowest and the highest speed of a core, in kHz.
    pub(crate) fn speeds(&self, number: usize) -> (u64, u64) {
        let core = self.core(number);
        let most = core.max_khz.unwrap_or(FASTEST);
        (core.min_khz.unwrap_or(SLOWEST).min(most), most)
    }

    /// The text of `/proc/cpuinfo` for an Arm processor. `of_each` has the lines before the features, for each core.
    pub fn arm_cpuinfo(&self, of_each: &str, features: &str) -> String {
        // The kernel takes two loops for each tick of the clock.
        let ticks = self.hardware().and_then(|phone| phone.timer_hz()).unwrap_or(USUAL_TIMER);
        let speed = format!("{}.{:02}", ticks / 500_000, ticks / 5_000 % 100);
        let mut text = String::new();
        for number in 0..self.cpu_count() {
            let core = self.core(number);
            let or = |given: Option<String>, other: &str| given.unwrap_or_else(|| other.to_owned());
            text += &format!(
                "processor\t: {number}\n{of_each}BogoMIPS\t: {speed}\nFeatures\t: {features}\nCPU implementer\t: {}\n\
                 CPU architecture: 8\nCPU variant\t: {}\nCPU part\t: {}\nCPU revision\t: {}\n\n",
                or(core.implementer, "0x41"),
                or(core.variant, "0x1"),
                or(core.part, "0xd0b"),
                core.revision.unwrap_or(0),
            );
        }
        if let Some(name) = self.hardware().and_then(|phone| phone.processor()) {
            text += &format!("Hardware\t: {name}\n");
        }
        text
    }

    /// A disk as the phone describes it: that for data, or that of the system.
    pub(crate) fn as_on_phone(&self, path: &str, mut disk: StatFs) -> StatFs {
        let is_in = |folder: &str| {
            path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let is_data = DATA.iter().any(|folder| is_in(folder));
        // A partition of which the platform has no files is a disk too.
        let is_disk = disk.blocks > 0 || crate::source_of(path).starts_with("/dev/");
        let Some(phone) = self.hardware().filter(|_| disk.bsize > 0 && is_disk) else { return disk };
        if !is_data {
            if phone.total_storage().is_some() {
                (disk.blocks, disk.bfree, disk.bavail) = (SYSTEM / disk.bsize, 0, 0);
                (disk.files, disk.ffree) = (OF_SYSTEM, 0);
            }
            return disk;
        }
        if let Some(total) = phone.total_storage() {
            disk.blocks = total / disk.bsize;
        }
        if let Some(free) = phone.free_storage() {
            (disk.bfree, disk.bavail) = (free / disk.bsize, free / disk.bsize);
        }
        // A disk of the phone that is smaller than what is free on the computer.
        (disk.bfree, disk.bavail) = (disk.bfree.min(disk.blocks), disk.bavail.min(disk.blocks));
        // Each block can be a file on the disk for data.
        (disk.files, disk.ffree) = (disk.blocks, disk.bavail);
        disk
    }
}
