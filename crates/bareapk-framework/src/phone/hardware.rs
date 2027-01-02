//! The processor, the memory and the storage.

use std::sync::Arc;

use bareapk_control::phone::Abi;
use bareapk_control::{Failure, FailureKind, Phone};
use bareapk_os::{Core, Hardware};
use bareapk_vm::Vm;

use super::{Part, Store};
use crate::session::Session;

pub(super) const PROCESSOR: Part =
    Part { works: &["processor"], fill: fill_processor, ..Part::new("processor") };
pub(super) const MEMORY: Part = Part { works: &["memory"], fill: fill_memory, ..Part::new("memory") };

/// The Java heap of an app that asks for a large one, and that of all others, in MB. A phone with 8 GB has these.
const LARGE_HEAP: u64 = 512;
const HEAP: u64 = 256;

/// The sizes of the Java heap in MB, the large one first.
pub(super) fn heap_mb(phone: &Phone) -> (u64, u64) {
    let memory = &phone.memory;
    let large =
        memory.heap_size_mb.unwrap_or_else(|| memory.heap_growth_limit_mb.unwrap_or(0).max(LARGE_HEAP));
    (large, memory.heap_growth_limit_mb.unwrap_or(HEAP).min(large))
}

/// The same in bytes, for the runtime.
pub(crate) fn heap(phone: &Phone) -> (usize, usize) {
    let (large, usual) = heap_mb(phone);
    ((large << 20) as usize, (usual << 20) as usize)
}

/// The kernel asks the phone itself, so it has no copy of a value.
impl Hardware for Store {
    fn core_count(&self) -> Option<usize> {
        self.now().processor.cores.as_ref().map(Vec::len)
    }

    fn core(&self, number: usize) -> Core {
        let phone = self.now();
        let Some(core) = phone.processor.cores.as_ref().and_then(|cores| cores.get(number)) else {
            return Core::default();
        };
        Core {
            implementer: core.implementer.clone(),
            part: core.part.clone(),
            variant: core.variant.clone(),
            revision: core.revision,
            min_khz: core.min_khz,
            max_khz: core.max_khz,
        }
    }

    fn serial(&self) -> Option<String> {
        self.now().identity.serial.clone()
    }

    fn processor(&self) -> Option<String> {
        self.now().processor.hardware.clone()
    }

    fn timer_hz(&self) -> Option<u64> {
        let maker = self.now().identity.soc_manufacturer.as_ref()?.to_lowercase();
        // From the public device trees of their processors.
        const CLOCKS: [(&str, u64); 6] = [
            ("google", 24_576_000),
            ("hisilicon", 1_920_000),
            ("mediatek", 13_000_000),
            ("samsung", 26_000_000),
            ("spreadtrum", 26_000_000),
            ("unisoc", 26_000_000),
        ];
        CLOCKS.iter().find(|(name, _)| maker.contains(name)).map(|(_, hertz)| *hertz)
    }

    fn features(&self) -> Option<Vec<String>> {
        self.now().processor.features.clone()
    }

    fn total_ram(&self) -> Option<u64> {
        self.now().memory.total_bytes
    }

    fn available_ram(&self) -> Option<u64> {
        self.now().memory.available_bytes
    }

    fn total_storage(&self) -> Option<u64> {
        self.now().memory.storage_total_bytes
    }

    fn free_storage(&self) -> Option<u64> {
        self.now().memory.storage_free_bytes
    }
}

/// The phone for the kernel of a session. One that says nothing costs nothing: the kernel gets it with the first change.
pub(crate) fn of_kernel(store: &Arc<Store>) -> Option<Arc<dyn Hardware>> {
    (*store.now() != Phone::default()).then(|| store.clone() as Arc<dyn Hardware>)
}

/// An app would use a feature that it finds, and end when the processor does not have it.
pub(super) fn check_features(phone: &Phone) -> Result<(), Failure> {
    #[cfg(feature = "code")]
    {
        let missing =
            bareapk_native::missing_features(phone.processor.features.as_deref().unwrap_or_default());
        if !missing.is_empty() {
            let text = format!(
                "device.processor.features has {}, which BareAPK cannot do. Leave it out.",
                missing.join(", ")
            );
            return Err(Failure::new(FailureKind::InvalidRequest, text));
        }
    }
    let _ = (phone, FailureKind::InvalidRequest);
    Ok(())
}

fn fill_processor(_: &Arc<Vm>, session: &Session, phone: &mut Phone) {
    let processor = &mut phone.processor;
    if processor.abis.is_none() {
        let list = session.os.property("ro.product.cpu.abilist").unwrap_or_default();
        let all = [Abi::Arm64, Abi::Arm, Abi::X64, Abi::X86];
        let known = |name: &str| all.into_iter().find(|abi| abi.name() == name);
        processor.abis = Some(list.split(',').filter_map(known).collect());
    }
    let count = session.os.cpu_count();
    processor.cores.get_or_insert_with(|| vec![bareapk_control::phone::Core::default(); count]);
}

fn fill_memory(_: &Arc<Vm>, session: &Session, phone: &mut Phone) {
    let (now, heap) = (session.os.sysinfo(), heap_mb(phone));
    let memory = &mut phone.memory;
    memory.total_bytes.get_or_insert(now.total_ram);
    memory.available_bytes.get_or_insert(now.available_ram);
    memory.is_low_ram.get_or_insert(false);
    memory.heap_size_mb.get_or_insert(heap.0);
    memory.heap_growth_limit_mb.get_or_insert(heap.1);
    if let Ok(disk) = session.os.statfs("/data") {
        memory.storage_total_bytes.get_or_insert(disk.blocks * disk.bsize);
        memory.storage_free_bytes.get_or_insert(disk.bavail * disk.bsize);
    }
}
