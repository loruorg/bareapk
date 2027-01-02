//! System properties, in the memory layout that bionic maps from `/dev/__properties__`.
//!
//! When that path is a file and not a folder, bionic takes it as one area with all properties. The area is a tree of name
//! parts, and beside each part a binary tree of its siblings, ordered by length and then by bytes.

use std::sync::Arc;
use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use parking_lot::Mutex;

use crate::Os;
use crate::abi::*;
use crate::errno::{Errno, Result};
use crate::fs::synthetic::Item;

const SIZE: usize = 256 * 1024;
const HEADER: usize = 128;
const MAGIC: u32 = 0x504f_5250;
const VERSION: u32 = 0xfc6e_d0ab;
/// Longest value with its zero, except for `ro.` properties.
const VALUE_MAX: usize = 92;
/// Size of a tree node before its name.
const NODE: usize = 20;
/// Size of a property before its name.
const INFO: usize = 4 + VALUE_MAX;
const LONG: u32 = 1 << 16;
const LONG_OFFSET: usize = 56;

const NODE_PROP: usize = 4;
const NODE_LEFT: usize = 8;
const NODE_RIGHT: usize = 12;
const NODE_CHILDREN: usize = 16;

#[derive(Default)]
pub(crate) struct Properties {
    /// Start of the area. Null until the session has made it.
    base: AtomicPtr<u8>,
    /// Name, place in the data, and value.
    all: Mutex<Vec<(String, usize, String)>>,
}

impl Properties {
    fn word(&self, at: usize) -> &AtomicU32 {
        debug_assert!(at + 4 <= SIZE && at.is_multiple_of(4));
        // SAFETY: the area has `SIZE` bytes, lives as long as the session, and all users in here pass aligned places in it.
        unsafe { &*self.base.load(Ordering::Acquire).add(at).cast::<AtomicU32>() }
    }

    fn put(&self, at: usize, bytes: &[u8]) {
        debug_assert!(at + bytes.len() <= SIZE);
        let base = self.base.load(Ordering::Acquire);
        // SAFETY: the range is inside of the area. Guests read it by the protocol of the serial number.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), base.add(at), bytes.len());
            *base.add(at + bytes.len()) = 0;
        }
    }

    /// Takes room in the data. Returns its offset there.
    fn alloc(&self, size: usize) -> Result<usize> {
        let size = size.next_multiple_of(4);
        let used = self.word(0).load(Ordering::Relaxed) as usize;
        if HEADER + used + size >= SIZE {
            return Err(Errno::ENOSPC);
        }
        self.word(0).store((used + size) as u32, Ordering::Relaxed);
        Ok(used)
    }

    fn name_at(&self, node: usize) -> &[u8] {
        let len = self.word(HEADER + node).load(Ordering::Relaxed) as usize;
        // SAFETY: names are written once, before the node is linked, and lie in the area.
        unsafe {
            std::slice::from_raw_parts(self.base.load(Ordering::Acquire).add(HEADER + node + NODE), len)
        }
    }

    /// Finds or makes the node of a name part below `parent`.
    fn child(&self, parent: usize, part: &[u8]) -> Result<usize> {
        let mut link = parent + NODE_CHILDREN;
        loop {
            let node = self.word(HEADER + link).load(Ordering::Relaxed) as usize;
            if node == 0 {
                let new = self.alloc(NODE + part.len() + 1)?;
                self.word(HEADER + new).store(part.len() as u32, Ordering::Relaxed);
                self.put(HEADER + new + NODE, part);
                self.word(HEADER + link).store(new as u32, Ordering::Release);
                return Ok(new);
            }
            let name = self.name_at(node);
            match part.len().cmp(&name.len()).then_with(|| part.cmp(name)) {
                std::cmp::Ordering::Equal => return Ok(node),
                std::cmp::Ordering::Less => link = node + NODE_LEFT,
                std::cmp::Ordering::Greater => link = node + NODE_RIGHT,
            }
        }
    }

    fn add(&self, name: &str, value: &str) -> Result<usize> {
        let mut node = 0;
        for part in name.split('.') {
            node = self.child(node, part.as_bytes())?;
        }
        let info = self.alloc(INFO + name.len() + 1)?;
        self.put(HEADER + info + INFO, name.as_bytes());
        if value.len() < VALUE_MAX {
            self.put(HEADER + info + 4, value.as_bytes());
            self.word(HEADER + info).store((value.len() as u32) << 24, Ordering::Release);
        } else {
            let text = b"Must use __system_property_read_callback() to read";
            let long = self.alloc(value.len() + 1)?;
            self.put(HEADER + long, value.as_bytes());
            self.put(HEADER + info + 4, text);
            self.word(HEADER + info + 4 + LONG_OFFSET).store((long - info) as u32, Ordering::Relaxed);
            self.word(HEADER + info).store((text.len() as u32) << 24 | LONG, Ordering::Release);
        }
        self.word(HEADER + node + NODE_PROP).store(info as u32, Ordering::Release);
        Ok(info)
    }
}

impl Os {
    pub(crate) fn start_properties(&self) -> Result<()> {
        let fd = self.memfd_create("properties", MFD_CLOEXEC)?;
        self.ftruncate(fd, SIZE as i64)?;
        // SAFETY: the mapping is new, and nobody unmaps it before the session ends.
        let base = unsafe { self.mmap(0, SIZE, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0)? };
        self.memory().set_name(base, SIZE, "/dev/__properties__");
        self.props.base.store(base as *mut u8, Ordering::Release);
        // The root node, and the place where bionic keeps the old value during a change.
        self.props.word(0).store((NODE + VALUE_MAX) as u32, Ordering::Relaxed);
        self.props.word(8).store(MAGIC, Ordering::Relaxed);
        self.props.word(12).store(VERSION, Ordering::Release);
        let file = self.file(fd)?;
        self.close(fd)?;
        self.props_file.set(file).map_err(|_| Errno::EEXIST)?;
        self.dev_fs.put(
            "__properties__",
            Item::Device(S_IFREG | 0o444, 0, |os, _, _| {
                let file = os.props_file.get().ok_or(Errno::ENOENT)?;
                let memory = file.downcast::<crate::shm::SharedMemory>().ok_or(Errno::EIO)?;
                Ok(Box::new(memory.read_only_copy()?))
            }),
        );
        Ok(())
    }

    /// The value of a system property. A missing one is `None`.
    pub fn property(&self, name: &str) -> Option<String> {
        self.props.all.lock().iter().find(|(n, ..)| n == name).map(|(_, _, v)| v.clone())
    }

    pub fn properties(&self) -> Vec<(String, String)> {
        self.props.all.lock().iter().map(|(n, _, v)| (n.clone(), v.clone())).collect()
    }

    /// Sets a system property as the system itself does. `EPERM` for a `ro.` property that exists.
    pub fn set_property(&self, name: &str, value: &str) -> Result<()> {
        if name.is_empty()
            || name.split('.').any(str::is_empty)
            || name.contains('\0')
            || value.contains('\0')
        {
            return Err(Errno::EINVAL);
        }
        let constant = name.starts_with("ro.");
        if value.len() >= VALUE_MAX && !constant {
            return Err(Errno::EINVAL);
        }
        let p = &self.props;
        let mut all = p.all.lock();
        if let Some((_, info, old)) = all.iter_mut().find(|(n, ..)| n == name) {
            if constant {
                return Err(Errno::EPERM);
            }
            // Readers see an odd number and take the copy of the old value, or wait.
            let serial = p.word(HEADER + *info);
            let before = serial.load(Ordering::Relaxed);
            p.put(HEADER + NODE, old.as_bytes());
            serial.store(before | 1, Ordering::SeqCst);
            p.put(HEADER + *info + 4, value.as_bytes());
            serial.store(
                (value.len() as u32) << 24 | (before | 1).wrapping_add(1) & 0xff_ffff,
                Ordering::SeqCst,
            );
            self.futex_wake(serial.as_ptr() as usize, usize::MAX, u32::MAX)?;
            *old = value.to_owned();
        } else {
            let info = p.add(name, value)?;
            all.push((name.to_owned(), info, value.to_owned()));
        }
        drop(all);
        let serial = p.word(4);
        serial.fetch_add(1, Ordering::SeqCst);
        self.futex_wake(serial.as_ptr() as usize, usize::MAX, u32::MAX)?;
        Ok(())
    }
}

/// Holds the memory behind the area.
pub(crate) type AreaFile = std::sync::OnceLock<Arc<crate::OpenFile>>;
