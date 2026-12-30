//! Wayland: memory that the program and the compositor share.
//!
//! The compositor says when it no longer reads a buffer. Most of them copy the pixels at once, so one buffer is enough. When
//! nothing changes, the window needs none, because the compositor has its copy.

use std::{
    os::fd::{AsFd, FromRawFd, OwnedFd},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use bareapk_control::{Bounds, FrameView};
use memmap2::MmapMut;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_registry::{self, WlRegistry},
        wl_shm::{self, WlShm},
        wl_shm_pool::{self, WlShmPool},
        wl_surface::WlSurface,
    },
};
use winit::{
    raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle},
    window::Window,
};

use super::super::{
    super::view::Place,
    Surface,
    pixels::touched,
    strips::{Paint, Strips},
};

const PIXEL: usize = 4;
/// A compositor that holds more buffers than this waits for something else than its next picture.
const MOST: usize = 3;
/// The version of `wl_surface` that takes damage in pixels of the buffer.
const PIXEL_DAMAGE: u32 = 4;

/// Hears what the compositor says about the buffers.
struct Listener;

struct Buffer {
    buffer: WlBuffer,
    map: MmapMut,
    size: (u32, u32),
    /// The compositor reads it.
    busy: Arc<AtomicBool>,
    strips: Strips,
    /// What has changed since this buffer was written.
    old: Bounds,
}

pub(super) struct Shared {
    connection: Connection,
    queue: EventQueue<Listener>,
    memory: WlShm,
    surface: WlSurface,
    buffers: Vec<Buffer>,
    /// The surface belongs to it, so it has to live longer.
    _window: Arc<Window>,
}

fn text(error: impl std::fmt::Display) -> String {
    format!("the Wayland compositor does not answer as expected: {error}")
}

/// Memory that has no name in the file system.
fn memory(bytes: usize) -> std::io::Result<(OwnedFd, MmapMut)> {
    // SAFETY: the name is a text with an end, and the flag is one of the function.
    let raw = unsafe { libc::memfd_create(c"bareapk-window".as_ptr(), libc::MFD_CLOEXEC) };
    if raw < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: the descriptor is new and belongs to nobody else.
    let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(raw) });
    file.set_len(bytes as u64)?;
    // SAFETY: only the compositor sees this memory too, and it only reads.
    let map = unsafe { MmapMut::map_mut(&file)? };
    Ok((file.into(), map))
}

impl Buffer {
    fn new(size: (u32, u32), shm: &WlShm, queue: &QueueHandle<Listener>) -> Result<Self, String> {
        let (width, height) = (size.0 as usize, size.1 as usize);
        let bytes = i32::try_from(width * height * PIXEL).map_err(|_| "the window is too large")?;
        let (file, map) =
            memory(bytes as usize).map_err(|error| format!("no memory for the window: {error}"))?;
        let busy = Arc::new(AtomicBool::new(false));
        let pool = shm.create_pool(file.as_fd(), bytes, queue, ());
        let stride = (width * PIXEL) as i32;
        let format = wl_shm::Format::Xrgb8888;
        let buffer =
            pool.create_buffer(0, size.0 as i32, size.1 as i32, stride, format, queue, Arc::clone(&busy));
        // The buffer keeps the memory of its pool.
        pool.destroy();
        Ok(Self { buffer, map, size, busy, strips: Strips::new(), old: Bounds::default() })
    }

    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

/// The memory of a buffer as a window to paint in.
struct Wall<'a> {
    pixels: &'a mut [u32],
    width: usize,
}

impl Wall<'_> {
    fn rows(&mut self, at: (u32, u32), size: (u32, u32)) -> impl Iterator<Item = &mut [u32]> {
        let (left, width) = (at.0 as usize, size.0 as usize);
        let rows = self.pixels.chunks_exact_mut(self.width).skip(at.1 as usize).take(size.1 as usize);
        rows.filter_map(move |row| row.get_mut(left..left + width))
    }
}

impl Paint for Wall<'_> {
    fn copy(&mut self, at: (u32, u32), size: (u32, u32), pixels: &[u32]) -> Result<(), String> {
        let from = pixels.chunks_exact(size.0 as usize);
        self.rows(at, size).zip(from).for_each(|(to, from)| to.copy_from_slice(from));
        Ok(())
    }

    fn black(&mut self, at: (u32, u32), size: (u32, u32)) -> Result<(), String> {
        self.rows(at, size).for_each(|row| row.fill(0));
        Ok(())
    }
}

impl Shared {
    pub fn new(window: &Arc<Window>) -> Result<Self, String> {
        let display = window.display_handle().map_err(|error| error.to_string())?;
        let handle = window.window_handle().map_err(|error| error.to_string())?;
        let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(handle)) =
            (display.as_raw(), handle.as_raw())
        else {
            return Err("the window belongs to no known display server".into());
        };
        // SAFETY: the display lives as long as the window, which this value keeps.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<Listener>(&connection).map_err(text)?;
        let memory = globals.bind(&queue.handle(), 1..=1, ()).map_err(text)?;
        // SAFETY: the pointer is a surface of this display and lives as long as the window.
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), handle.surface.as_ptr().cast()) };
        let surface = WlSurface::from_id(&connection, id.map_err(text)?).map_err(text)?;
        let _window = Arc::clone(window);
        Ok(Self { connection, queue, memory, surface, buffers: Vec::new(), _window })
    }

    /// A buffer that the compositor does not read.
    fn free(&mut self, size: (u32, u32)) -> Result<Buffer, String> {
        // Events come in with those of the window, which another thread reads.
        self.queue.dispatch_pending(&mut Listener).map_err(text)?;
        self.buffers.retain(|b| b.size == size);
        if self.buffers.len() >= MOST && self.buffers.iter().all(Buffer::is_busy) {
            self.queue.roundtrip(&mut Listener).map_err(text)?;
        }
        let free = self.buffers.iter().position(|b| !b.is_busy());
        match free.or_else(|| (self.buffers.len() >= MOST).then_some(0)) {
            Some(place) => Ok(self.buffers.remove(place)),
            None => Buffer::new(size, &self.memory, &self.queue.handle()),
        }
    }
}

impl Surface for Shared {
    fn show(&mut self, frame: &FrameView<'_>, place: Place, window: (u32, u32)) -> Result<(), String> {
        self.buffers.iter_mut().for_each(|b| b.old = b.old.union(frame.damage));
        let mut next = self.free(window)?;
        let mut wall = Wall { pixels: bytemuck::cast_slice_mut(&mut next.map[..]), width: window.0 as usize };
        let missing = FrameView { damage: next.old.union(frame.damage), ..*frame };
        let all = next.strips.show(&missing, place, window, &mut wall)?;
        next.old = Bounds::default();
        next.busy.store(true, Ordering::Release);

        self.surface.attach(Some(&next.buffer), 0, 0);
        let part = touched(frame.damage, (frame.width, frame.height), place);
        if all || self.surface.version() < PIXEL_DAMAGE {
            self.surface.damage(0, 0, i32::MAX, i32::MAX);
        } else {
            let (x, y) = (place.left as i32 + part.left, place.top as i32 + part.top);
            self.surface.damage_buffer(x, y, part.right - part.left, part.bottom - part.top);
        }
        self.surface.commit();
        self.buffers.push(next);
        self.connection.flush().map_err(text)
    }

    /// A buffer that the compositor has given back can go without a change on the screen.
    fn rest(&mut self) {
        // A connection that is gone also ends the window.
        let _ = self.queue.dispatch_pending(&mut Listener);
        self.buffers.retain(Buffer::is_busy);
        let _ = self.connection.flush();
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Listener {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShm, ()> for Listener {
    fn event(_: &mut Self, _: &WlShm, _: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlShmPool, ()> for Listener {
    fn event(
        _: &mut Self,
        _: &WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, Arc<AtomicBool>> for Listener {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        busy: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            busy.store(false, Ordering::Release);
        }
    }
}
