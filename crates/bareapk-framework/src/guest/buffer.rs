//! `AHardwareBuffer`: pixels that guest code shares with the rest of the system.

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gl::device::{Region, Texture};
use bareapk_gl::egl::Egl;
use bareapk_native::{Loan, Thread, user};
use bareapk_os::abi::MSG_CMSG_CLOEXEC;
use bareapk_os::{Control, Errno, Os};
use bareapk_vm::Peer;
use parking_lot::Mutex;

use super::lent::address_of;
use super::{Answer, Guest, Library};
use crate::natives::graphics::hardware_buffer::{self, BufferPeer};

/// The buffers of a process, by the address that the app has for each. Two words behind it lies an `ANativeWindowBuffer`, as on
/// a phone. Programs with a graphics driver of their own read that one without asking, and its address is the name of the buffer
/// for EGL.
#[derive(Default)]
pub(super) struct Buffers(Mutex<Table>);

#[derive(Default)]
struct Table {
    all: HashMap<u64, Lent>,
    /// The distance from a buffer to its `ANativeWindowBuffer`.
    head: u64,
    /// The address for each memory, which has the same one in all of its objects.
    addresses: HashMap<u64, u64>,
}

struct Lent {
    buffer: Arc<BufferPeer>,
    /// How many names the app has for it.
    count: usize,
    _memory: Loan,
}

/// Two words of a class, and then the parts of `ANativeWindowBuffer`: a base, five numbers, the layers, the handle, the usage,
/// and room for more.
fn native_form(t: &mut Thread, b: &BufferPeer) -> Vec<u8> {
    /// `_bfr`
    const MAGIC: u32 = 0x5f62_6672;
    let word = t.abi().word() as usize;
    let size = if t.abi().is_wide() { 168 } else { 96 };
    let mut out = vec![0; 2 * word];
    out.extend(MAGIC.to_le_bytes());
    out.extend((size as u32).to_le_bytes());
    out.resize(out.len() + 4 * word, 0);
    // Whoever holds the base with its own functions holds the buffer.
    for name in ["AHardwareBuffer_acquire", "AHardwareBuffer_release"] {
        let libraries = ["libnativewindow.so", "libandroid.so"];
        let function = libraries.iter().find_map(|library| t.system_symbol(library, name).ok());
        out.extend_from_slice(&function.unwrap_or(0).to_le_bytes()[..word]);
    }
    let usage = b.usage as u64;
    for number in [b.width as u32, b.height as u32, b.stride(), b.format as u32, usage as u32] {
        out.extend(number.to_le_bytes());
    }
    out.resize(out.len().next_multiple_of(word), 0);
    out.extend_from_slice(&(b.layers as u64).to_le_bytes()[..word]);
    // No handle: the memory of the card belongs to this program.
    out.resize((out.len() + 2 * word).next_multiple_of(8), 0);
    out.extend(usage.to_le_bytes());
    out.resize(2 * word + size, 0);
    out
}

/// The distance from a buffer to its `ANativeWindowBuffer`.
pub(crate) fn head_of(t: &Thread) -> u64 {
    2 * t.abi().word()
}

impl Table {
    /// The address of a buffer, or that of its `ANativeWindowBuffer`, as the first of the two.
    fn key(&self, at: u64) -> u64 {
        if self.all.contains_key(&at) { at } else { at.wrapping_sub(self.head) }
    }
}

impl Buffers {
    /// Gives the app an address, which it must give back. Zero when there is no memory for it.
    pub fn lend(&self, t: &mut Thread, buffer: Arc<BufferPeer>) -> u64 {
        let at = self.name(t, buffer, 0);
        if let Some(lent) = self.0.lock().all.get_mut(&at) {
            lent.count += 1;
        }
        at
    }

    /// The address of a buffer that somebody else holds for the app. It stays until the end of the process.
    pub fn lend_for_ever(&self, t: &mut Thread, buffer: Arc<BufferPeer>) -> u64 {
        self.name(t, buffer, 1)
    }

    fn name(&self, t: &mut Thread, buffer: Arc<BufferPeer>, count: usize) -> u64 {
        let id = buffer.bitmap.id();
        if let Some(known) = self.0.lock().addresses.get(&id) {
            return *known;
        }
        let bytes = native_form(t, &buffer);
        let Ok(memory) = t.lend(bytes) else { return 0 };
        let (at, mut table) = (address_of(t, &memory), self.0.lock());
        // Another thread can have been faster.
        let at = *table.addresses.entry(id).or_insert(at);
        table.head = head_of(t);
        table.all.entry(at).or_insert(Lent { buffer, count, _memory: memory });
        at
    }

    pub fn get(&self, at: u64) -> Option<Arc<BufferPeer>> {
        let table = self.0.lock();
        table.all.get(&table.key(at)).map(|lent| lent.buffer.clone())
    }

    fn acquire(&self, at: u64) -> bool {
        let mut table = self.0.lock();
        let at = table.key(at);
        table.all.get_mut(&at).map(|lent| lent.count += 1).is_some()
    }

    fn release(&self, at: u64) -> bool {
        let gone = {
            let mut table = self.0.lock();
            let at = table.key(at);
            let Some(lent) = table.all.get_mut(&at) else { return false };
            lent.count = lent.count.saturating_sub(1);
            if lent.count > 0 {
                return true;
            }
            let gone = table.all.remove(&at);
            if let Some(lent) = &gone {
                table.addresses.remove(&lent.buffer.bitmap.id());
            }
            gone
        };
        drop(gone);
        true
    }
}

/// Bits of the usage for programs that read or write the memory.
const CPU_READ: u64 = 0xf;
const CPU_WRITE: u64 = 0xf0;

impl BufferPeer {
    fn whole(&self) -> Region {
        let info = self.bitmap.info();
        Region { level: 0, at: [0; 3], size: [info.width, info.height, 1] }
    }

    /// Red, green, blue and alpha of all pixels.
    fn pixels(&self) -> Option<Vec<u8>> {
        let bitmap = &self.bitmap;
        let plain = bitmap.converted(ImageInfo::rgba(bitmap.width(), bitmap.height()))?;
        Some(plain.read().bytes()[..plain.byte_count()].to_vec())
    }

    /// The picture for OpenGL, which is the same each time.
    pub fn picture(&self, egl: &Egl) -> Option<Arc<dyn Texture>> {
        let mut own = self.drawn.lock();
        if own.is_none() {
            let info = *self.bitmap.info();
            *own = egl.picture_from_pixels(info.width, info.height, &self.pixels()?).ok();
        }
        own.clone()
    }

    /// Brings what OpenGL has drawn to the memory.
    pub fn bring(&self) {
        let Some(picture) = self.drawn.lock().clone() else { return };
        let bitmap = &self.bitmap;
        let drawn =
            Bitmap::from_bytes(ImageInfo::rgba(bitmap.width(), bitmap.height()), &picture.read(self.whole()));
        let Some(own) = drawn.and_then(|d| d.converted(*bitmap.info())) else { return };
        let (from, mut to) = (own.read(), bitmap.write());
        let len = from.bytes().len().min(to.bytes().len());
        to.bytes_mut()[..len].copy_from_slice(&from.bytes()[..len]);
    }

    /// Brings what the app has written to OpenGL.
    pub fn give(&self) {
        let picture = self.drawn.lock().clone();
        if let Some((picture, pixels)) = picture.and_then(|p| Some((p, self.pixels()?))) {
            picture.write(self.whole(), &pixels);
        }
    }
}

const INVALID: u64 = -22i64 as u64;
const NO_MEMORY: u64 = -12i64 as u64;

/// `AHardwareBuffer_Desc`: width, height, layers, format, usage, stride, two reserved numbers.
fn write_description(at: u64, b: &BufferPeer) -> bool {
    let usage = b.usage as u64;
    let words = [
        b.width as u32,
        b.height as u32,
        b.layers as u32,
        b.format as u32,
        usage as u32,
        (usage >> 32) as u32,
        b.stride(),
        0,
        0,
        0,
    ];
    user::write(at, words).is_ok()
}

fn allocate(g: &Guest, t: &mut Thread) -> Answer {
    let Ok(words) = user::read::<[u32; 6]>(t.argument(0)) else { return Ok(INVALID) };
    let usage = u64::from(words[4]) | u64::from(words[5]) << 32;
    let [width, height, layers, format] = [words[0], words[1], words[2], words[3]].map(|w| w as i32);
    let made = hardware_buffer::create(width, height, format, layers.max(1), usage as i64);
    let Some(buffer) = made else { return Ok(NO_MEMORY) };
    let name = g.buffers.lend(t, Arc::new(buffer));
    Ok(if t.write_address(t.argument(1), name).is_ok() { 0 } else { INVALID })
}

fn supported(_: &Guest, t: &mut Thread) -> Answer {
    let words: [u32; 4] = user::read(t.argument(0)).unwrap_or_default();
    Ok((words[0] > 0 && words[1] > 0 && hardware_buffer::is_known(words[3] as i32)) as u64)
}

fn describe(g: &Guest, t: &mut Thread) -> Answer {
    if let Some(b) = g.buffers.get(t.argument(0)) {
        write_description(t.argument(1), &b);
    }
    Ok(0)
}

/// Lends the pixels to the guest, and says how large a pixel and a row are if it asks.
fn lock_pixels(g: &Guest, t: &Thread, with_info: bool) -> Option<()> {
    let mut from = t.arguments();
    let b = g.buffers.get(from.integer().ok()?)?;
    let (usage, _fence, _part) = (from.long().ok()?, from.integer().ok()?, from.integer().ok()?);
    let at = from.integer().ok()?;
    if usage & CPU_READ != 0 {
        b.bring();
    }
    if with_info {
        let pixel = b.bitmap.info().format.bytes() as i32;
        user::write(from.integer().ok()?, pixel).ok()?;
        user::write(from.integer().ok()?, pixel * b.stride() as i32).ok()?;
    }
    t.write_address(at, g.lend_pixels(t, &b.bitmap).ok()?).ok()
}

fn lock(g: &Guest, t: &mut Thread) -> Answer {
    // The fence and the rectangle change nothing: the memory is always ready.
    Ok(if lock_pixels(g, t, false).is_some() { 0 } else { INVALID })
}

fn lock_with_info(g: &Guest, t: &mut Thread) -> Answer {
    Ok(if lock_pixels(g, t, true).is_some() { 0 } else { INVALID })
}

fn unlock(g: &Guest, t: &mut Thread) -> Answer {
    let Some(b) = g.buffers.get(t.argument(0)) else { return Ok(INVALID) };
    g.take_pixels(&b.bitmap);
    if b.usage as u64 & CPU_WRITE != 0 {
        b.give();
    }
    if t.argument(1) != 0 {
        // No fence.
        let _ = user::write(t.argument(1), -1i32);
    }
    Ok(0)
}

fn from_java(g: &Guest, t: &mut Thread) -> Answer {
    let handle = t.argument(1);
    let found = g.java(t, |java| match java.object(handle).filter(|r| !r.is_null()) {
        Some(object) => hardware_buffer::of_object(java.env, object).map(|b| Some(b.share())),
        None => Ok(None),
    });
    // The caller does not own the result of this function, so it stays until the end of the session.
    Ok(found.flatten().map_or(0, |b| g.buffers.lend_for_ever(t, Arc::new(b))))
}

fn to_java(g: &Guest, t: &mut Thread) -> Answer {
    let Some(b) = g.buffers.get(t.argument(1)) else { return Ok(0) };
    let made = g.java(t, |java| {
        let peer = Peer::new(java.env, b.share());
        Ok(java.local(java.env.new_object("android/hardware/HardwareBuffer", "(J)V", (peer.raw(),))?))
    });
    Ok(made.unwrap_or(0))
}

/// The number is the same in all processes of the app.
fn id(g: &Guest, t: &mut Thread) -> Answer {
    let Some(b) = g.buffers.get(t.argument(0)) else { return Ok(INVALID) };
    let written = user::write(t.argument(1), b.bitmap.id());
    Ok(if written.is_ok() { 0 } else { INVALID })
}

/// The bytes that go with the file of a buffer. Only the other function reads them.
const MESSAGE: [u8; 16] = *b"AHardwareBuffer\0";

/// The errors of the two functions are numbers of Linux below zero.
fn failed(e: Errno) -> u64 {
    e.as_syscall() as u64
}

fn send(g: &Guest, t: &mut Thread) -> Answer {
    let (Some(b), socket) = (g.buffers.get(t.argument(0)), t.argument(1) as i32) else { return Ok(INVALID) };
    let os = t.os();
    let sent = os.open_thing("/dmabuf:", b).and_then(|file| {
        let sent = os.sendmsg(socket, &MESSAGE, 0, None, &[Control::Rights(vec![file])]);
        let _ = os.close(file);
        sent
    });
    Ok(sent.map_or_else(failed, |_| 0))
}

fn take_from(os: &Os, socket: i32) -> bareapk_os::Result<Arc<BufferPeer>> {
    let mut bytes = [0; MESSAGE.len()];
    let got = os.recvmsg(socket, &mut bytes, MSG_CMSG_CLOEXEC)?;
    let files = got.control.iter().flat_map(|c| match c {
        Control::Rights(files) => &files[..],
        Control::Credentials { .. } => &[],
    });
    let mut found = Err(Errno::EINVAL);
    for &file in files {
        let thing = os.thing_of(file);
        let _ = os.close(file);
        found = thing.and_then(|thing| thing.downcast().map_err(|_| Errno::EINVAL));
    }
    found
}

fn receive(g: &Guest, t: &mut Thread) -> Answer {
    Ok(match take_from(t.os(), t.argument(0) as i32) {
        Ok(b) => {
            let name = g.buffers.lend(t, b);
            if t.write_address(t.argument(1), name).is_ok() { 0 } else { INVALID }
        }
        Err(e) => failed(e),
    })
}

impl Guest {
    /// The picture of a buffer for OpenGL.
    pub fn buffer_picture(&self, name: u64, egl: &Egl) -> Option<Arc<dyn Texture>> {
        self.buffers.get(name)?.picture(egl)
    }
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("AHardwareBuffer_allocate", allocate),
        ("AHardwareBuffer_isSupported", supported),
        ("AHardwareBuffer_acquire", |g, t| Ok(g.buffers.acquire(t.argument(0)) as u64)),
        ("AHardwareBuffer_release", |g, t| Ok(g.buffers.release(t.argument(0)) as u64)),
        ("AHardwareBuffer_describe", describe),
        ("AHardwareBuffer_lock", lock),
        ("AHardwareBuffer_lockAndGetInfo", lock_with_info),
        ("AHardwareBuffer_unlock", unlock),
        ("AHardwareBuffer_getId", id),
        ("AHardwareBuffer_sendHandleToUnixSocket", send),
        ("AHardwareBuffer_recvHandleFromUnixSocket", receive),
        ("AHardwareBuffer_fromHardwareBuffer", from_java),
        ("AHardwareBuffer_toHardwareBuffer", to_java),
    ])
}
