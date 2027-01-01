//! The processor, the memory and the storage.

use std::sync::Arc;

use bareapk_control::{Failure, FailureKind, Phone};
use bareapk_os::{Core, Hardware};
use bareapk_vm::Vm;

use super::{Part, Store};
use crate::session::Session;

pub(super) const PROCESSOR: Part =
    Part { works: &["processor.hardware", "processor.cores", "processor.features"], ..Part::new("processor") };
pub(super) const MEMORY: Part = Part {
    works: &[
        "memory.total_bytes",
        "memory.available_bytes",
        "memory.storage_total_bytes",
        "memory.storage_free_bytes",
    ],
    fill: fill_memory,
    ..Part::new("memory")
};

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

    fn processor(&self) -> Option<String> {
        self.now().processor.hardware.clone()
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
pub(crate) fn check_features(phone: &Phone) -> Result<(), Failure> {
    #[cfg(feature = "code")]
    {
        let missing = bareapk_native::missing_features(phone.processor.features.as_deref().unwrap_or_default());
        if !missing.is_empty() {
            let text = format!("device.processor.features has {}, which BareAPK cannot do. Leave it out.", missing.join(", "));
            return Err(Failure::new(FailureKind::InvalidRequest, text));
        }
    }
    let _ = (phone, FailureKind::InvalidRequest);
    Ok(())
}

fn fill_memory(_: &Arc<Vm>, session: &Session, phone: &mut Phone) {
    let (now, memory) = (session.os.sysinfo(), &mut phone.memory);
    memory.total_bytes.get_or_insert(now.total_ram);
    memory.available_bytes.get_or_insert(now.available_ram);
    if let Ok(disk) = session.os.statfs("/data") {
        memory.storage_total_bytes.get_or_insert(disk.blocks * disk.bsize);
        memory.storage_free_bytes.get_or_insert(disk.bavail * disk.bsize);
    }
}
