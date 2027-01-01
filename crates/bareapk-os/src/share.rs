//! How much memory each process of an app has. All of them run in one process of the host, so the host only knows the sum. What
//! can be told apart are the objects of Java and the memory that the process has mapped. The rest counts as shared: code, files,
//! and what the runtime keeps for all.

use std::sync::Arc;

use crate::Os;

/// Counts the bytes that the objects of a runtime take.
pub type CountObjects = Box<dyn Fn() -> u64 + Send + Sync>;

/// The memory of one process, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessMemory {
    pub virtual_size: u64,
    pub peak: u64,
    /// What it has alone, and all that the processes of the app share.
    pub resident: u64,
    /// What it has alone, and an equal part of what they share. The sum over all processes is the memory of the program.
    pub proportional: u64,
    /// What it has alone.
    pub private: u64,
    /// The objects of Java, which are a part of what it has alone.
    pub objects: u64,
}

impl Os {
    /// Sets who counts the objects of the runtime in this process.
    pub fn count_objects_with(&self, count: CountObjects) {
        *self.objects.lock() = Some(count);
    }

    /// The memory of this process.
    pub fn own_memory(&self) -> ProcessMemory {
        let (all, known) = (self.memory_use(), self.known());
        // They are counted once, because the app makes more of them meanwhile.
        let objects = self.object_bytes().min(all.resident);
        let Some(others) = others_of(&known, self) else {
            return ProcessMemory {
                virtual_size: all.virtual_size,
                peak: all.peak,
                resident: all.resident,
                proportional: all.resident,
                private: all.resident,
                objects,
            };
        };
        let private = (objects + self.memory.own_bytes()).min(all.resident);
        let others = others.iter().map(|os| os.alone()).sum::<u64>().min(all.resident - private);
        let shared = all.resident - private - others;
        ProcessMemory {
            virtual_size: all.virtual_size,
            peak: all.peak.saturating_sub(others),
            resident: private + shared,
            proportional: private + shared / known.len() as u64,
            private,
            objects,
        }
    }

    /// The memory of a process of the app. `None` when the caller sees none with this number.
    pub fn memory_of(&self, pid: i32) -> Option<ProcessMemory> {
        if pid == self.identity.pid {
            return Some(self.own_memory());
        }
        Some(self.relatives().into_iter().find(|os| os.identity.pid == pid)?.own_memory())
    }

    /// How many of `bytes`, which the whole program has, count for the process `pid`.
    pub fn part_of(&self, pid: i32, bytes: u64) -> u64 {
        let known = self.known();
        let alone: u64 = known.iter().map(|os| os.alone()).sum();
        let own = known.iter().find(|os| os.identity.pid == pid).map_or(0, |os| os.alone());
        (own + bytes.saturating_sub(alone) / known.len().max(1) as u64).min(bytes)
    }

    /// Number and name of each process with a runtime that the caller sees, this one first.
    pub fn runtimes(&self) -> Vec<(i32, String)> {
        let name = |os: &Os| os.objects.lock().is_some().then(|| (os.identity.pid, os.process_name()));
        let own = Some(self).filter(|os| !os.is_over()).and_then(name);
        own.into_iter().chain(self.relatives().iter().filter_map(|os| name(os))).collect()
    }

    /// The processes of the app that have memory. A command of a shell has none, and works with that of the app.
    fn known(&self) -> Vec<Arc<Os>> {
        let mut all = self.family.all();
        all.retain(|os| os.objects.lock().is_some() || !os.memory.areas().is_empty());
        all
    }

    fn object_bytes(&self) -> u64 {
        self.objects.lock().as_ref().map_or(0, |count| count())
    }

    /// What can be told apart from the memory of the other processes.
    fn alone(&self) -> u64 {
        self.object_bytes() + self.memory.own_bytes()
    }
}

/// `None` when nobody is there beside `os`.
fn others_of<'a>(known: &'a [Arc<Os>], os: &Os) -> Option<Vec<&'a Arc<Os>>> {
    let others: Vec<_> = known.iter().filter(|other| other.identity.pid != os.identity.pid).collect();
    (!others.is_empty()).then_some(others)
}

#[cfg(test)]
mod tests {
    use crate::abi::{MAP_ANONYMOUS, MAP_PRIVATE, PROT_READ, PROT_WRITE};
    use crate::{Child, Os, OsConfig};
    use std::sync::Arc;

    const LEN: usize = 8 << 20;

    /// Maps memory and writes to half of it.
    fn fill(os: &Os) {
        // SAFETY: new memory at a place that the kernel chooses, and the writes stay inside of it.
        unsafe {
            let at = os.mmap(0, LEN, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0).unwrap();
            (at as *mut u8).write_bytes(7, LEN / 2);
        }
    }

    #[test]
    fn processes_share_what_nobody_has_alone() {
        let os = Os::new(OsConfig::default()).unwrap();
        os.count_objects_with(Box::new(|| 3 << 20));
        let single = os.own_memory();
        assert_eq!((single.private, single.proportional), (single.resident, single.resident));
        assert_eq!(single.objects, 3 << 20);

        let (beside, _end) =
            os.child(Child { folder: "/".into(), is_beside: true, ..Child::default() }).unwrap();
        beside.count_objects_with(Box::new(|| 1 << 20));
        fill(&beside);
        let (first, second) = (os.own_memory(), os.memory_of(beside.getpid()).unwrap());
        assert_eq!((first.objects, second.objects), (3 << 20, 1 << 20));
        assert!(first.private >= 3 << 20 && first.private < 4 << 20, "{first:?}");
        if cfg!(not(target_os = "wasi")) {
            assert!((5 << 20..6 << 20).contains(&second.private), "{second:?}");
        }
        for one in [first, second] {
            assert!(one.private < one.proportional && one.proportional < one.resident, "{one:?}");
        }
        assert_eq!(os.runtimes().len(), 2);
        assert_eq!(os.memory_of(1), None);
        beside.end_signals();
        assert!(!beside.is_over() && !os.is_over(), "only the first process can be over while it serves");
        let parts = [&os, &beside].map(|one: &Arc<Os>| os.part_of(one.getpid(), 100 << 20));
        assert!((100 << 20) - parts.iter().sum::<u64>() < 2 && parts[0] < parts[1], "{parts:?}");
    }
}
