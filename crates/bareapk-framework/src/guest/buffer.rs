//! `AHardwareBuffer`: pixels that guest code shares with the rest of the system.

use std::sync::Arc;

use bareapk_gfx::bitmap::ImageInfo;
use bareapk_native::{Thread, user};
use bareapk_vm::Peer;

use super::{Answer, Guest, Library};
use crate::natives::graphics::hardware_buffer::{self, BufferPeer};

/// The buffer keeps its own name for the memory, so it lives longer than the Java object.
pub(crate) struct Buffer(pub BufferPeer);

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
    let name = g.buffers.lend(Arc::new(Buffer(buffer)));
    Ok(if user::write(t.argument(1), name).is_ok() { 0 } else { INVALID })
}

fn supported(_: &Guest, t: &mut Thread) -> Answer {
    let words: [u32; 4] = user::read(t.argument(0)).unwrap_or_default();
    Ok((words[0] > 0 && words[1] > 0 && hardware_buffer::is_known(words[3] as i32)) as u64)
}

fn describe(g: &Guest, t: &mut Thread) -> Answer {
    if let Some(b) = g.buffers.get(t.argument(0)) {
        write_description(t.argument(1), &b.0);
    }
    Ok(0)
}

fn lock(g: &Guest, t: &mut Thread) -> Answer {
    // The fence and the rectangle change nothing: the memory is always ready.
    let Some(b) = g.buffers.get(t.argument(0)) else { return Ok(INVALID) };
    let written = user::write(t.argument(4), b.0.bitmap.address() as u64);
    Ok(if written.is_ok() { 0 } else { INVALID })
}

fn lock_with_info(g: &Guest, t: &mut Thread) -> Answer {
    let Some(b) = g.buffers.get(t.argument(0)) else { return Ok(INVALID) };
    let pixel = b.0.bitmap.info().format.bytes() as i32;
    let written = user::write(t.argument(4), b.0.bitmap.address() as u64)
        .and_then(|()| user::write(t.argument(5), pixel))
        .and_then(|()| user::write(t.argument(6), pixel * b.0.stride() as i32));
    Ok(if written.is_ok() { 0 } else { INVALID })
}

fn unlock(g: &Guest, t: &mut Thread) -> Answer {
    let Some(b) = g.buffers.get(t.argument(0)) else { return Ok(INVALID) };
    b.0.bitmap.notify_changed();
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
    Ok(found.flatten().map_or(0, |b| g.buffers.lend(Arc::new(Buffer(b)))))
}

fn to_java(g: &Guest, t: &mut Thread) -> Answer {
    let Some(b) = g.buffers.get(t.argument(1)) else { return Ok(0) };
    let made = g.java(t, |java| {
        let peer = Peer::new(java.env, b.0.share());
        Ok(java.local(java.env.new_object("android/hardware/HardwareBuffer", "(J)V", (peer.raw(),))?))
    });
    Ok(made.unwrap_or(0))
}

impl Guest {
    /// Width, height and pixels of a buffer, for textures.
    pub fn buffer_pixels(&self, name: u64) -> Option<(u32, u32, Vec<u8>)> {
        let bitmap = self.buffers.get(name)?.0.bitmap.clone();
        let info = ImageInfo::rgba(bitmap.width(), bitmap.height());
        let plain = bitmap.converted(info)?;
        let pixels = plain.read().bytes()[..plain.byte_count()].to_vec();
        Some((info.width, info.height, pixels))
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
        ("AHardwareBuffer_getId", |_, t| {
            // The name of the buffer is never used twice at the same time.
            let written = user::write(t.argument(1), t.argument(0));
            Ok(if written.is_ok() { 0 } else { INVALID })
        }),
        ("AHardwareBuffer_fromHardwareBuffer", from_java),
        ("AHardwareBuffer_toHardwareBuffer", to_java),
    ])
}
