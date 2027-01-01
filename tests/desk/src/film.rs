//! Every picture that a Wayland compositor puts on its output, with its time. It shows what a person would see, also when the
//! program itself counts more.

use std::os::fd::AsFd as _;
use std::os::unix::fs::FileExt as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{Format, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use crate::Shot;

/// The film goes on until the compositor ends. Whoever wants it takes what is there.
pub struct Film(Arc<Mutex<Vec<Shot>>>);

#[derive(Default)]
struct Camera {
    /// Format, width, height and bytes of a row.
    size: Option<(Format, u32, u32, u32)>,
    /// The compositor has named all kinds of memory that it writes into.
    asked: bool,
    /// The time of the picture that was copied, or None when the copy has failed.
    copied: Option<Option<Duration>>,
}

struct Memory {
    file: std::fs::File,
    buffer: WlBuffer,
    bytes: Vec<u8>,
    size: (Format, u32, u32, u32),
}

fn text(error: impl std::fmt::Display) -> String {
    format!("the compositor gives no film: {error}")
}

impl Film {
    /// Films an output of the compositor at this socket. The first one has the number 0.
    pub fn start(socket: &Path, output: usize) -> Result<Self, String> {
        let connection = Connection::from_socket(UnixStream::connect(socket).map_err(text)?).map_err(text)?;
        let (globals, queue) = registry_queue_init::<Camera>(&connection).map_err(text)?;
        let handle = queue.handle();
        let manager: ZwlrScreencopyManagerV1 = globals.bind(&handle, 3..=3, ()).map_err(text)?;
        let outputs = globals.contents().clone_list();
        let output = outputs.iter().filter(|g| g.interface == "wl_output").nth(output);
        let output = output.ok_or_else(|| text("it has no such screen"))?.name;
        let output: WlOutput = globals.registry().bind(output, 1, &handle, ());
        let shm: WlShm = globals.bind(&handle, 1..=1, ()).map_err(text)?;
        let shots = Arc::new(Mutex::new(Vec::new()));
        let own = Arc::clone(&shots);
        // It ends with the compositor, whose connection it waits for.
        std::thread::spawn(move || _ = record(queue, &manager, &output, &shm, &own));
        Ok(Self(shots))
    }

    /// The pictures since the last call.
    pub fn take(&self) -> Vec<Shot> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

fn record(
    mut queue: EventQueue<Camera>,
    manager: &ZwlrScreencopyManagerV1,
    output: &WlOutput,
    shm: &WlShm,
    shots: &Mutex<Vec<Shot>>,
) -> Result<(), String> {
    let handle = queue.handle();
    let mut memory: Option<Memory> = None;
    loop {
        let mut camera = Camera::default();
        let frame = manager.capture_output(0, output, &handle, ());
        while !camera.asked {
            queue.blocking_dispatch(&mut camera).map_err(text)?;
        }
        let size = camera.size.ok_or("the compositor writes into no memory that is shared")?;
        let own = match memory.take().filter(|m| m.size == size) {
            Some(own) => memory.insert(own),
            None => memory.insert(Memory::new(size, shm, &handle).map_err(text)?),
        };
        // The answer comes with the next picture that is different.
        frame.copy_with_damage(&own.buffer);
        while camera.copied.is_none() {
            queue.blocking_dispatch(&mut camera).map_err(text)?;
        }
        frame.destroy();
        if let Some(Some(at)) = camera.copied {
            own.file.read_exact_at(&mut own.bytes, 0).map_err(text)?;
            let shot = Shot::new(at, &own.bytes, (size.1, size.2, size.3));
            shots.lock().unwrap_or_else(PoisonError::into_inner).push(shot);
        }
    }
}

impl Memory {
    fn new(
        size: (Format, u32, u32, u32),
        shm: &WlShm,
        handle: &QueueHandle<Camera>,
    ) -> std::io::Result<Self> {
        let (format, width, height, stride) = size;
        let length = stride * height;
        let file = tempfile::tempfile()?;
        file.set_len(length.into())?;
        let pool = shm.create_pool(file.as_fd(), length as i32, handle, ());
        let buffer = pool.create_buffer(0, width as i32, height as i32, stride as i32, format, handle, ());
        pool.destroy();
        Ok(Self { file, buffer, bytes: vec![0; length as usize], size })
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for Camera {
    fn event(
        own: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        match event {
            Event::Buffer { format: WEnum::Value(format), width, height, stride } => {
                own.size = Some((format, width, height, stride));
            }
            Event::BufferDone => own.asked = true,
            Event::Ready { tv_sec_hi, tv_sec_lo, tv_nsec } => {
                let seconds = u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo);
                own.copied = Some(Some(Duration::new(seconds, tv_nsec)));
            }
            Event::Failed => own.copied = Some(None),
            _ => {}
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Camera {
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
delegate_noop!(Camera: ignore ZwlrScreencopyManagerV1);
delegate_noop!(Camera: ignore WlOutput);
delegate_noop!(Camera: ignore WlShm);
delegate_noop!(Camera: ignore WlShmPool);
delegate_noop!(Camera: ignore WlBuffer);
