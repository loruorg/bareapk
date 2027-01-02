//! `AImageReader` and `AImage`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_native::{Loan, Thread, user};
use parking_lot::Mutex;

use super::{Answer, Guest, INVALID_OBJECT, INVALID_PARAMETER, Library, OK, UNKNOWN, addresses};
use crate::guest::buffer::Buffer;
use crate::guest::window::Window;
use crate::guest::worker::Busy;
use crate::natives::graphics::hardware_buffer::BufferPeer;
use crate::natives::media::images::{Image, Images, Plane, Without};

/// `AMEDIA_IMGREADER_*`.
const NO_BUFFER: i32 = -30_001;
const MAX_IMAGES: i32 = -30_002;
const CANNOT_LOCK: i32 = -30_003;

/// A result of a function for pictures, with the number of the error.
type Done = Result<(), i32>;
/// The function of the app that hears of new pictures, and its word.
type Listener = Option<(u64, u64)>;

pub(in crate::guest) struct Reader {
    images: Arc<Images>,
    window: Arc<Window>,
    listener: Mutex<Listener>,
    /// The thread that calls the app, once it must.
    news: Mutex<Option<Sender<()>>>,
    busy: Busy,
}

/// A picture that the app has.
pub(in crate::guest) struct Taken {
    image: Arc<Image>,
    reader: Arc<Images>,
    /// Copies of the planes for a guest that cannot reach them.
    lent: Mutex<HashMap<usize, Loan>>,
}

impl Taken {
    /// The address where the guest finds a plane.
    fn lend(&self, t: &Thread, n: usize, plane: Plane) -> Option<u64> {
        if t.abi().is_wide() {
            return Some(plane.address);
        }
        let mut lent = self.lent.lock();
        if let Some(known) = lent.get(&n) {
            return Some(known.address());
        }
        let made = t.lend(user::read_bytes(plane.address, plane.size).ok()?).ok()?;
        let at = made.address();
        lent.insert(n, made);
        Some(at)
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.reader.give_back(&self.image);
    }
}

/// `AIMAGE_FORMAT_JPEG`.
const JPEG: i32 = 0x100;

/// The format as the NDK names it.
fn known_format(own: i32) -> i32 {
    if own == crate::natives::media::images::JPEG { JPEG } else { own }
}

/// Makes a reader from `count` arguments. The number `usage` has 64 bits. `places` has the numbers of the format, of the most
/// images and of the place for the result.
fn new(g: &Guest, t: &mut Thread, count: usize, usage: Option<usize>, places: [usize; 3]) -> Answer {
    let mut rest = t.arguments();
    let all: Vec<u64> = (0..count)
        .map(|i| if usage == Some(i) { rest.long() } else { rest.integer() }.unwrap_or(0))
        .collect();
    let [format, most, out] = places.map(|i| all[i]);
    let most = most as i32;
    // The surface has the number of the platform for files.
    let format = if format as i32 == JPEG { crate::natives::media::images::JPEG } else { format as i32 };
    let (width, height) = (t.argument(0) as i32, t.argument(1) as i32);
    if width < 1 || height < 1 || most < 1 || out == 0 {
        return Ok(INVALID_PARAMETER as u64);
    }
    let images = g.vm().and_then(|vm| Images::new(&vm, width, height, format, most as usize));
    let Some(images) = images else { return Ok(UNKNOWN as u64) };
    let window = g.window_of(&images.target);
    // The window belongs to the reader.
    g.windows.name(&window);
    let (listener, news) = (Mutex::default(), Mutex::default());
    let name = g.readers.lend(Arc::new(Reader { images, window, listener, news, busy: Busy::default() }));
    Ok(if t.write_address(out, name).is_ok() { OK } else { INVALID_PARAMETER } as u64)
}

impl Reader {
    /// Takes no pictures any more, and ends the thread that calls the app.
    pub fn close(&self) {
        self.images.close();
        self.busy.close();
        *self.news.lock() = None;
    }
}

fn delete(g: &Guest, t: &mut Thread) -> Answer {
    let Some(r) = g.readers.remove(t.argument(0)) else { return Ok(INVALID_OBJECT as u64) };
    r.close();
    r.busy.end();
    g.windows.remove(g.windows.name(&r.window));
    Ok(OK as u64)
}

fn listen(g: &Guest, t: &mut Thread) -> Answer {
    let Some(r) = g.readers.get(t.argument(0)) else { return Ok(INVALID_OBJECT as u64) };
    // `AImageReader_ImageListener`: the word, and the function.
    let at = t.argument(1);
    let listener = if at == 0 { None } else { addresses::<2>(t, at).ok() };
    let listener = listener.map(|[word, function]| (function, word)).filter(|l| l.0 != 0);
    *r.listener.lock() = listener;
    let mut news = r.news.lock();
    if listener.is_none() || news.is_some() {
        return Ok(OK as u64);
    }
    let (tell, told) = channel();
    let (guest, name) = (g.me.clone(), t.argument(0));
    let started = g.worker(t, "image reader", move |t| {
        for () in told {
            let Some(r) = guest.upgrade().and_then(|g| g.readers.get(name)) else { return };
            let listener = *r.listener.lock();
            if let Some((function, word)) = listener
                && r.busy.call(t, function, &[word, name]).is_none()
            {
                return;
            }
        }
    });
    if !started {
        return Ok(UNKNOWN as u64);
    }
    *news = Some(tell.clone());
    let tell = Mutex::new(tell);
    r.images.set_listener(Some(Box::new(move || {
        // The thread ends only with the app or the reader.
        let _ = tell.lock().send(());
    })));
    Ok(OK as u64)
}

fn take(g: &Guest, t: &mut Thread, last: bool) -> Answer {
    let Some(r) = g.readers.get(t.argument(0)) else { return Ok(INVALID_OBJECT as u64) };
    let taken = if last { r.images.take_last() } else { r.images.take() };
    Ok(match taken {
        Ok(image) => {
            let name =
                g.images.lend(Arc::new(Taken { image, reader: r.images.clone(), lent: Mutex::default() }));
            if t.write_address(t.argument(1), name).is_ok() { OK } else { INVALID_PARAMETER }
        }
        Err(Without::Pictures) => NO_BUFFER,
        Err(Without::Room) => MAX_IMAGES,
    } as u64)
}

/// Writes a number about a reader.
fn tell(g: &Guest, t: &Thread, f: fn(&Images) -> i32) -> Answer {
    let Some(r) = g.readers.get(t.argument(0)) else { return Ok(INVALID_OBJECT as u64) };
    Ok(if user::write(t.argument(1), f(&r.images)).is_ok() { OK } else { INVALID_PARAMETER } as u64)
}

/// Works with the picture of the first argument.
fn with(g: &Guest, t: &Thread, f: impl FnOnce(&Image) -> Done) -> Answer {
    let Some(taken) = g.images.get(t.argument(0)) else { return Ok(INVALID_OBJECT as u64) };
    Ok(match f(&taken.image) {
        Ok(()) => OK,
        Err(e) => e,
    } as u64)
}

fn give<T: user::Plain>(at: u64, v: T) -> Done {
    user::write(at, v).map_err(|_| INVALID_PARAMETER)
}

fn plane(g: &Guest, t: &mut Thread, f: impl FnOnce(&Thread, Plane) -> Done) -> Answer {
    let n = t.argument(1) as usize;
    with(g, t, |image| {
        let planes = image.planes();
        if planes.is_empty() {
            return Err(CANNOT_LOCK);
        }
        f(t, *planes.get(n).ok_or(INVALID_PARAMETER)?)
    })
}

fn hardware_buffer(g: &Guest, t: &mut Thread) -> Answer {
    // `USAGE_CPU_READ_OFTEN` and `USAGE_GPU_SAMPLED_IMAGE`.
    const USAGE: i64 = 0x103;
    with(g, t, |image| {
        let pixels = image.pixels();
        let bitmap = Bitmap::from_bytes(ImageInfo::rgba(pixels.width, pixels.height), &pixels.pixels);
        let (width, height) = (pixels.width as i32, pixels.height as i32);
        let bitmap = bitmap.ok_or(UNKNOWN)?;
        let buffer = BufferPeer { bitmap, format: 1, width, height, layers: 1, usage: USAGE };
        // The app does not release it, so it stays until the end of the session.
        let name = g.buffers.lend(Arc::new(Buffer::new(buffer)));
        t.write_address(t.argument(1), name).map_err(|_| INVALID_PARAMETER)
    })
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("AImageReader_new", |g, t| new(g, t, 5, None, [2, 3, 4])),
        ("AImageReader_newWithUsage", |g, t| new(g, t, 6, Some(3), [2, 4, 5])),
        ("AImageReader_newWithDataSpace", |g, t| new(g, t, 7, Some(2), [4, 3, 6])),
        ("AImageReader_delete", delete),
        ("AImageReader_getWindow", |g, t| {
            let Some(r) = g.readers.get(t.argument(0)) else { return Ok(INVALID_OBJECT as u64) };
            let written = t.write_address(t.argument(1), g.windows.name(&r.window));
            Ok(if written.is_ok() { OK } else { INVALID_PARAMETER } as u64)
        }),
        ("AImageReader_getWidth", |g, t| tell(g, t, |i| i.target.size().0)),
        ("AImageReader_getHeight", |g, t| tell(g, t, |i| i.target.size().1)),
        ("AImageReader_getFormat", |g, t| tell(g, t, |i| known_format(i.format))),
        ("AImageReader_getMaxImages", |g, t| tell(g, t, |i| i.most as i32)),
        ("AImageReader_setImageListener", listen),
        // No picture is taken away from the app.
        ("AImageReader_setBufferRemovedListener", |_, _| Ok(0)),
        ("AImageReader_acquireNextImage", |g, t| take(g, t, false)),
        ("AImageReader_acquireLatestImage", |g, t| take(g, t, true)),
        // A picture is finished when it comes, so there is nothing to wait for.
        ("AImageReader_acquireNextImageAsync", |g, t| {
            let _ = user::write(t.argument(2), -1i32);
            take(g, t, false)
        }),
        ("AImageReader_acquireLatestImageAsync", |g, t| {
            let _ = user::write(t.argument(2), -1i32);
            take(g, t, true)
        }),
        ("AImage_delete", |g, t| Ok(g.images.release(t.argument(0)).into())),
        ("AImage_deleteAsync", |g, t| Ok(g.images.release(t.argument(0)).into())),
        ("AImage_getWidth", |g, t| with(g, t, |i| give(t.argument(1), i.size().0 as i32))),
        ("AImage_getHeight", |g, t| with(g, t, |i| give(t.argument(1), i.size().1 as i32))),
        ("AImage_getFormat", |g, t| with(g, t, |i| give(t.argument(1), known_format(i.format)))),
        ("AImage_getDataSpace", |g, t| with(g, t, |_| give(t.argument(1), 0i32))),
        ("AImage_getTimestamp", |g, t| with(g, t, |i| give(t.argument(1), i.time))),
        ("AImage_getCropRect", |g, t| {
            with(g, t, |i| give(t.argument(1), [0, 0, i.size().0 as i32, i.size().1 as i32]))
        }),
        ("AImage_getNumberOfPlanes", |g, t| with(g, t, |i| give(t.argument(1), i.planes().len() as i32))),
        ("AImage_getPlanePixelStride", |g, t| plane(g, t, |t, p| give(t.argument(2), p.pixel as i32))),
        ("AImage_getPlaneRowStride", |g, t| plane(g, t, |t, p| give(t.argument(2), p.row as i32))),
        ("AImage_getPlaneData", |g, t| {
            plane(g, t, |t, p| {
                let at = g.images.get(t.argument(0)).and_then(|i| i.lend(t, t.argument(1) as usize, p));
                t.write_address(t.argument(2), at.ok_or(CANNOT_LOCK)?).map_err(|_| INVALID_PARAMETER)?;
                give(t.argument(3), p.size as i32)
            })
        }),
        ("AImage_getHardwareBuffer", hardware_buffer),
    ])
}
