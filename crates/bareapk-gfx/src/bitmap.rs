//! Pictures in memory.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Weak};

use parking_lot::{ArcRwLockWriteGuard, Mutex, RawRwLockRecursive, RecursiveRwLock};

use crate::color::{Color, ColorSpace, Xform};
use crate::gain::GainMap;
use crate::geom::IRect;
use crate::raster::blit::fill_row;
use crate::raster::format::{self, PixelFormat};
use crate::raster::lanes::{N, Quad};

/// What the alpha of a pixel means.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AlphaType {
    Opaque,
    Premultiplied,
    Unpremultiplied,
}

/// Size and pixel format of a bitmap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageInfo {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub alpha: AlphaType,
    pub space: ColorSpace,
}

impl ImageInfo {
    /// 8888 with premultiplied alpha in sRGB.
    pub fn rgba(width: u32, height: u32) -> ImageInfo {
        ImageInfo {
            width,
            height,
            format: PixelFormat::Rgba8888,
            alpha: AlphaType::Premultiplied,
            space: ColorSpace::SRGB,
        }
    }

    pub fn with_format(self, format: PixelFormat) -> ImageInfo {
        let alpha = if format.has_alpha() { self.alpha } else { AlphaType::Opaque };
        ImageInfo { format, alpha, ..self }
    }

    pub fn stride(&self) -> usize {
        self.width as usize * self.format.bytes()
    }

    pub fn bounds(&self) -> IRect {
        let k = |v: u32| v.min(i32::MAX as u32) as i32;
        IRect::new(0, 0, k(self.width), k(self.height))
    }
}

/// The memory of a bitmap, aligned to 16 bytes.
#[derive(Clone, Debug, Default)]
pub struct PixelBuf {
    /// Empty while the pixels rest.
    words: Box<[u128]>,
    len: usize,
    resting: Option<Resting>,
}

/// Makes the pixels of a bitmap again.
type Origin = Arc<dyn Fn() -> Option<Bitmap> + Send + Sync>;

/// Where the pixels are while they take no memory of their own.
#[derive(Clone)]
enum Resting {
    Packed(Box<[u8]>),
    /// They are not there at all.
    Origin(Origin),
}

impl std::fmt::Debug for Resting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Resting::Packed(bytes) => write!(f, "Packed({} bytes)", bytes.len()),
            Resting::Origin(_) => f.write_str("Origin"),
        }
    }
}

impl PixelBuf {
    /// Zeroed memory, or `None` when there is not enough of it.
    fn new(len: usize) -> Option<PixelBuf> {
        let words = bytemuck::allocation::try_zeroed_slice_box(len.div_ceil(16)).ok()?;
        Some(PixelBuf { words, len, resting: None })
    }

    pub fn bytes(&self) -> &[u8] {
        &bytemuck::cast_slice(&self.words)[..self.len]
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        &mut bytemuck::cast_slice_mut(&mut self.words)[..self.len]
    }

    /// Packs the pixels if that saves half of the memory. Pixels that can be made again are only packed when that takes almost
    /// nothing, and else dropped.
    fn rest(&mut self, origin: Option<Origin>) {
        if self.resting.is_some() {
            return;
        }
        let mut out = Vec::new();
        let most = self.len / if origin.is_some() { 16 } else { 2 };
        self.resting = if bareapk_mem::pack_words(self.bytes(), &mut out, most) {
            Some(Resting::Packed(out.into()))
        } else {
            origin.map(Resting::Origin)
        };
        if self.resting.is_some() {
            self.words = Box::default();
        }
    }

    fn wake(&mut self) {
        let Some(resting) = self.resting.take() else { return };
        self.words = bytemuck::zeroed_slice_box(self.len.div_ceil(16));
        let whole = match resting {
            Resting::Packed(packed) => bareapk_mem::unpack_words(&packed, self.bytes_mut()),
            Resting::Origin(origin) => origin().is_some_and(|made| {
                let (made, own) = (made.read(), self.bytes_mut());
                let same = made.bytes().len() == own.len();
                if same {
                    own.copy_from_slice(made.bytes());
                }
                same
            }),
        };
        debug_assert!(whole, "resting pixels come back");
    }
}

/// Bitmaps with at least this many bytes are packed when nobody uses them.
const WORTH: usize = 16 << 10;

/// The large bitmaps of the process.
static LARGE: Mutex<Vec<Weak<Memory>>> = Mutex::new(Vec::new());

/// Memory of pictures that were only a step on the way to others, for the next ones.
static SPARE: Mutex<Vec<PixelBuf>> = Mutex::new(Vec::new());

/// An effect over the whole screen has about this many pictures at a time.
const MOST_SPARE: usize = 3;

/// Packs or drops the pixels of all bitmaps, and drops their smaller copies. For a time when nothing is drawn. The next use of a
/// bitmap brings its pixels back.
pub fn rest_bitmaps() {
    SPARE.lock().clear();
    let all: Vec<Arc<Memory>> = {
        let mut list = LARGE.lock();
        list.retain(|m| m.strong_count() > 0);
        list.iter().filter_map(Weak::upgrade).collect()
    };
    for memory in all {
        *memory.levels.lock() = None;
        // Whoever draws the bitmap has a lock or the pixels themselves.
        if let Some(mut pixels) = memory.pixels.try_write()
            && let Some(pixels) = Arc::get_mut(&mut pixels)
            && !memory.lent.load(Ordering::SeqCst)
        {
            let origin = memory.origin.lock().clone();
            let now = memory.generation.load(Ordering::Acquire);
            pixels.rest(origin.filter(|(of, _)| *of == now).map(|(_, origin)| origin));
        }
    }
}

/// What all clones of a bitmap share.
struct Memory {
    /// Readers take the buffer out and hold no lock, so nobody waits for them. A change makes a copy when somebody still reads.
    pixels: Arc<RecursiveRwLock<Arc<PixelBuf>>>,
    generation: AtomicU32,
    /// How many times guest code has locked the pixels. Meanwhile they stay where they are, and readers get a copy.
    locks: AtomicU32,
    /// Guest code had the address once. It can still use it, so the pixels do not rest.
    lent: AtomicBool,
    levels: Mutex<Option<(u32, Arc<Vec<Bitmap>>)>>,
    /// How to make the pixels again, and the generation that they had.
    origin: Mutex<Option<(u32, Origin)>>,
    /// Another picture gets the memory afterwards.
    scratch: bool,
}

impl Drop for Memory {
    fn drop(&mut self) {
        // Without clones only a reader can still have the pixels.
        if self.scratch
            && let Some(pixels) = Arc::get_mut(&mut self.pixels)
            && let Some(pixels) = Arc::get_mut(pixels.get_mut())
        {
            let pixels = std::mem::take(pixels);
            if pixels.resting.is_none() && pixels.len >= WORTH {
                let mut spare = SPARE.lock();
                if spare.len() == MOST_SPARE {
                    spare.remove(0);
                }
                spare.push(pixels);
            }
        }
    }
}

impl std::fmt::Debug for Memory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Memory").field("pixels", &self.pixels).finish_non_exhaustive()
    }
}

/// Pixels to look at. They stay as they are when somebody changes the bitmap meanwhile.
#[derive(Debug)]
pub struct PixelsRead(Arc<PixelBuf>);

impl PixelsRead {
    pub fn bytes(&self) -> &[u8] {
        self.0.bytes()
    }
}

/// The pixels of a bitmap for a change. Others wait for its end, so nobody may wait for another bitmap meanwhile.
#[derive(Debug)]
pub struct PixelsWrite(ArcRwLockWriteGuard<RawRwLockRecursive, Arc<PixelBuf>>);

impl PixelsWrite {
    pub fn bytes(&self) -> &[u8] {
        self.0.bytes()
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // `Bitmap::write` has made sure that nobody else has them, so this copies nothing.
        Arc::make_mut(&mut self.0).bytes_mut()
    }
}

/// A picture in memory. Clones share the pixels, so a display list shows later changes, as in Android.
#[derive(Clone, Debug)]
pub struct Bitmap {
    info: ImageInfo,
    stride: usize,
    memory: Arc<Memory>,
    /// `Bitmap.setHasMipMap`.
    pub mipmaps: bool,
    /// How much brighter its parts become on a target with room above white.
    pub gain: Option<Arc<GainMap>>,
}

/// `Bitmap.createBitmap` refuses more memory than this.
const MAX_BYTES: u64 = 1 << 31;

/// Fills everything with the first `N` bytes of `one`.
fn repeat<const N: usize>(to: &mut [u8], one: [u8; 8]) {
    to.as_chunks_mut::<N>().0.fill(std::array::from_fn(|i| one[i]));
}

impl Bitmap {
    /// A cleared bitmap. `None` when it is too large or there is no memory.
    pub fn new(info: ImageInfo) -> Option<Bitmap> {
        let size = info.stride() as u64 * info.height as u64;
        if size > MAX_BYTES {
            return None;
        }
        Some(Bitmap::in_memory(info, PixelBuf::new(size as usize)?, false))
    }

    /// A bitmap whose pixels are made when somebody needs them. `make` gives them in exactly this form.
    pub(crate) fn later(
        info: ImageInfo,
        make: impl Fn() -> Option<Bitmap> + Send + Sync + 'static,
    ) -> Option<Bitmap> {
        let size = info.stride() as u64 * info.height as u64;
        if size > MAX_BYTES {
            return None;
        }
        let resting = Some(Resting::Origin(Arc::new(make)));
        Some(Bitmap::in_memory(info, PixelBuf { words: Box::default(), len: size as usize, resting }, false))
    }

    /// A bitmap whose pixels have any colours, for a picture that is soon gone.
    pub(crate) fn scratch(info: ImageInfo) -> Option<Bitmap> {
        let size = info.stride() as u64 * info.height as u64;
        if size > MAX_BYTES {
            return None;
        }
        let size = size as usize;
        let mut spare = SPARE.lock();
        let fits = |p: &PixelBuf| (size..=size * 2).contains(&(p.words.len() * 16));
        let old = spare.iter().position(fits).map(|at| spare.remove(at));
        drop(spare);
        let pixels = match old {
            Some(old) => PixelBuf { len: size, ..old },
            None => PixelBuf::new(size)?,
        };
        Some(Bitmap::in_memory(info, pixels, true))
    }

    fn in_memory(info: ImageInfo, pixels: PixelBuf, scratch: bool) -> Bitmap {
        let size = pixels.len;
        let memory = Arc::new(Memory {
            pixels: Arc::new(RecursiveRwLock::new(Arc::new(pixels))),
            generation: AtomicU32::new(0),
            locks: AtomicU32::new(0),
            lent: AtomicBool::new(false),
            levels: Mutex::default(),
            origin: Mutex::default(),
            scratch,
        });
        if size >= WORTH {
            let mut list = LARGE.lock();
            // The list only grows when most of it is alive.
            if list.len() == list.capacity() {
                list.retain(|m| m.strong_count() > 0);
            }
            list.push(Arc::downgrade(&memory));
        }
        Bitmap { info, stride: info.stride(), memory, mipmaps: false, gain: None }
    }

    /// Takes rows without gaps. `None` when there are too few bytes.
    pub fn from_bytes(info: ImageInfo, bytes: &[u8]) -> Option<Bitmap> {
        let b = Bitmap::new(info)?;
        let mut w = b.write();
        let to = w.bytes_mut();
        to.copy_from_slice(bytes.get(..to.len())?);
        drop(w);
        Some(b)
    }

    pub fn info(&self) -> &ImageInfo {
        &self.info
    }

    pub fn width(&self) -> u32 {
        self.info.width
    }

    pub fn height(&self) -> u32 {
        self.info.height
    }

    /// Bytes from one row to the next.
    pub fn stride(&self) -> usize {
        self.stride
    }

    pub fn byte_count(&self) -> usize {
        self.stride * self.info.height as usize
    }

    /// The size of the memory, which `reconfigure` does not change.
    pub fn allocation(&self) -> usize {
        self.memory.pixels.read().len
    }

    /// Two bitmaps over the same memory.
    pub fn shares_pixels(&self, other: &Bitmap) -> bool {
        Arc::ptr_eq(&self.memory, &other.memory)
    }

    /// A number that no other bitmap has while a clone of this one lives.
    pub fn id(&self) -> u64 {
        Arc::as_ptr(&self.memory) as u64
    }

    /// Changes with each change of the pixels.
    pub fn generation(&self) -> u32 {
        self.memory.generation.load(Ordering::Acquire)
    }

    /// To be called after someone wrote to the memory without [`Bitmap::write`].
    pub fn notify_changed(&self) {
        self.memory.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// The present pixels. This waits only for somebody who changes them now.
    pub fn read(&self) -> PixelsRead {
        let pixels = self.memory.pixels.read();
        if pixels.resting.is_none() {
            return self.reader(&pixels);
        }
        drop(pixels);
        let mut pixels = self.memory.pixels.write();
        Arc::make_mut(&mut pixels).wake();
        self.reader(&pixels)
    }

    fn reader(&self, pixels: &Arc<PixelBuf>) -> PixelsRead {
        // The guest writes to locked pixels when it wants.
        let is_locked = self.memory.locks.load(Ordering::SeqCst) > 0;
        PixelsRead(if is_locked { Arc::new(PixelBuf::clone(pixels)) } else { pixels.clone() })
    }

    /// The pixels for a change, which is counted. Readers of before keep what they have.
    pub fn write(&self) -> PixelsWrite {
        let mut pixels = self.memory.pixels.write_arc();
        Arc::make_mut(&mut pixels).wake();
        self.notify_changed();
        PixelsWrite(pixels)
    }

    /// Says how the present pixels can be made again. Then they need no memory while nobody uses them. A change of the pixels
    /// ends this.
    pub fn set_origin(&self, again: impl Fn() -> Option<Bitmap> + Send + Sync + 'static) {
        *self.memory.origin.lock() = Some((self.generation(), Arc::new(again)));
    }

    /// The address of the pixels, for guest code that works on them until [`unlock_pixels`](Self::unlock_pixels). Until then
    /// they stay there. Guests race with others as on a phone.
    pub fn lock_pixels(&self) -> *mut u8 {
        let mut pixels = self.memory.pixels.write();
        self.memory.lent.store(true, Ordering::SeqCst);
        self.memory.locks.fetch_add(1, Ordering::SeqCst);
        // Somebody who reads now keeps the old ones. During a lock there are no such readers, so another lock moves nothing.
        let pixels = Arc::make_mut(&mut pixels);
        pixels.wake();
        pixels.words.as_mut_ptr().cast()
    }

    /// The end of one lock. Guest code can have changed the pixels.
    pub fn unlock_pixels(&self) {
        // The number changes only under this lock.
        let _alone = self.memory.pixels.write();
        // An end without a lock is only a change.
        let locks = self.memory.locks.load(Ordering::SeqCst).saturating_sub(1);
        self.memory.locks.store(locks, Ordering::SeqCst);
        self.notify_changed();
    }

    /// `Bitmap.reconfigure`: another size and format in the same memory. False when it does not fit.
    pub fn reconfigure(&mut self, info: ImageInfo) -> bool {
        if info.stride() as u64 * info.height as u64 > self.allocation() as u64 {
            return false;
        }
        self.info = info;
        self.stride = info.stride();
        self.notify_changed();
        true
    }

    pub fn set_alpha_type(&mut self, alpha: AlphaType) {
        self.info.alpha = if self.info.format.has_alpha() { alpha } else { AlphaType::Opaque };
        self.notify_changed();
    }

    pub fn set_color_space(&mut self, space: ColorSpace) {
        self.info.space = space;
        self.notify_changed();
    }

    pub fn with_gain(self, gain: Option<Arc<GainMap>>) -> Bitmap {
        Bitmap { gain, ..self }
    }

    /// Fills everything with one colour, given in sRGB.
    pub fn erase(&self, color: Color) {
        self.erase_in(color, &ColorSpace::SRGB);
    }

    /// Fills everything with one colour of a space.
    pub fn erase_in(&self, color: Color, space: &ColorSpace) {
        let c = Xform::new(space, &self.info.space).color(color);
        let c = match self.info.alpha {
            AlphaType::Unpremultiplied => [c.r, c.g, c.b, c.a],
            AlphaType::Premultiplied => c.premultiplied(),
            AlphaType::Opaque => [c.r, c.g, c.b, 1.0],
        };
        let mut one = [0u8; 8];
        let size = self.info.format.bytes();
        format::store(self.info.format, &mut one, 1, &Quad::splat(c));
        let mut w = self.write();
        let bytes = w.bytes_mut();
        // The size is a constant in each case, because a call for each pixel takes twenty times as long.
        match size {
            1 => bytes.fill(one[0]),
            2 => repeat::<2>(bytes, one),
            4 => fill_row(bytes.as_chunks_mut().0, [one[0], one[1], one[2], one[3]]),
            _ => repeat::<8>(bytes, one),
        }
    }

    /// One pixel without premultiplied alpha, in the colour space of the bitmap.
    pub fn pixel(&self, x: u32, y: u32) -> Option<Color> {
        if x >= self.info.width || y >= self.info.height {
            return None;
        }
        let size = self.info.format.bytes();
        let at = y as usize * self.stride + x as usize * size;
        let mut q = Quad::default();
        format::load(self.info.format, &self.read().bytes()[at..at + size], 1, &mut q);
        let [r, g, b, a] = q.get(0);
        Some(match self.info.alpha {
            AlphaType::Premultiplied => Color::from_premultiplied([r, g, b, a]),
            AlphaType::Unpremultiplied => Color::new(r, g, b, a),
            AlphaType::Opaque => Color::new(r, g, b, 1.0),
        })
    }

    /// Copies all pixels, but not the gain map, into another format, alpha type and colour space.
    pub fn converted(&self, to: ImageInfo) -> Option<Bitmap> {
        let to = ImageInfo { width: self.info.width, height: self.info.height, ..to };
        let out = Bitmap::new(to)?;
        {
            let read = self.read();
            let mut write = out.write();
            if to == self.info && self.stride == out.stride {
                let n = out.byte_count();
                write.bytes_mut()[..n].copy_from_slice(&read.bytes()[..n]);
            } else {
                convert(&self.info, read.bytes(), self.stride, &to, write.bytes_mut(), out.stride);
            }
        }
        Some(out)
    }

    /// A copy of a part. `None` when the part is not inside.
    pub fn cropped(&self, r: IRect) -> Option<Bitmap> {
        if r.is_empty() || !self.info.bounds().contains(&r) {
            return None;
        }
        let info = ImageInfo { width: r.width() as u32, height: r.height() as u32, ..self.info };
        let out = Bitmap::new(info)?;
        {
            let read = self.read();
            let mut write = out.write();
            let n = info.stride();
            let x = r.left as usize * info.format.bytes();
            for (i, row) in write.bytes_mut().chunks_exact_mut(n).enumerate() {
                let at = (r.top as usize + i) * self.stride + x;
                row.copy_from_slice(&read.bytes()[at..at + n]);
            }
        }
        Some(out)
    }

    /// Same size, format and pixels.
    pub fn same_as(&self, other: &Bitmap) -> bool {
        if self.info != other.info {
            return false;
        }
        let (a, b) = (self.read(), other.read());
        let n = self.info.stride();
        (0..self.info.height as usize)
            .all(|y| a.bytes()[y * self.stride..][..n] == b.bytes()[y * other.stride..][..n])
    }

    /// Halved copies, from the largest to a single pixel.
    pub(crate) fn levels(&self) -> Arc<Vec<Bitmap>> {
        let generation = self.generation();
        let mut slot = self.memory.levels.lock();
        if let Some((g, levels)) = &*slot
            && *g == generation
        {
            return levels.clone();
        }
        let mut levels: Vec<Bitmap> = Vec::new();
        loop {
            let last = levels.last().unwrap_or(self);
            if last.width() <= 1 && last.height() <= 1 {
                break;
            }
            let Some(next) = last.halved() else { break };
            levels.push(next);
        }
        let levels = Arc::new(levels);
        *slot = Some((generation, levels.clone()));
        levels
    }

    fn halved(&self) -> Option<Bitmap> {
        let info = ImageInfo {
            width: (self.info.width / 2).max(1),
            height: (self.info.height / 2).max(1),
            ..self.info
        };
        let out = Bitmap::new(info)?;
        {
            let read = self.read();
            let mut write = out.write();
            let size = info.format.bytes();
            let load = |x: usize, y: usize| {
                let (x, y) = (x.min(self.info.width as usize - 1), y.min(self.info.height as usize - 1));
                let mut q = Quad::default();
                format::load(info.format, &read.bytes()[y * self.stride + x * size..][..size], 1, &mut q);
                q.get(0)
            };
            let mut q = Quad::default();
            for (y, row) in write.bytes_mut().chunks_exact_mut(out.stride).enumerate() {
                for (i, part) in row.chunks_mut(N * size).enumerate() {
                    let n = part.len() / size;
                    for k in 0..n {
                        let (x2, y2) = ((i * N + k) * 2, y * 2);
                        let p = [load(x2, y2), load(x2 + 1, y2), load(x2, y2 + 1), load(x2 + 1, y2 + 1)];
                        q.set(k, std::array::from_fn(|c| p.iter().map(|v| v[c]).sum::<f32>() * 0.25));
                    }
                    format::store(info.format, part, n, &q);
                }
            }
        }
        Some(out)
    }
}

/// Converts rows of pixels between two formats of the same size.
pub fn convert(
    from: &ImageInfo,
    src: &[u8],
    src_stride: usize,
    to: &ImageInfo,
    dst: &mut [u8],
    dst_stride: usize,
) {
    let xform = Xform::new(&from.space, &to.space);
    let (fs, ts) = (from.format.bytes(), to.format.bytes());
    let mut q = Quad::default();
    for y in 0..from.height.min(to.height) as usize {
        let width = from.width.min(to.width) as usize;
        let a = &src[y * src_stride..][..width * fs];
        let b = &mut dst[y * dst_stride..][..width * ts];
        for (a, b) in a.chunks(N * fs).zip(b.chunks_mut(N * ts)) {
            let n = a.len() / fs;
            format::load(from.format, a, n, &mut q);
            if from.alpha == AlphaType::Opaque {
                q.a.0 = [1.0; N];
            }
            let unpremultiplied = from.alpha != AlphaType::Premultiplied;
            if !xform.is_none() {
                if !unpremultiplied {
                    q.unpremultiply(n);
                }
                xform.apply(&mut q, n);
            }
            let is_unpremultiplied = unpremultiplied || !xform.is_none();
            match to.alpha {
                AlphaType::Premultiplied if is_unpremultiplied => q.premultiply(n),
                AlphaType::Unpremultiplied if !is_unpremultiplied => q.unpremultiply(n),
                _ => {}
            }
            format::store(to.format, b, n, &q);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `rest_bitmaps` reaches the bitmaps of all threads, so only one test at a time may look at what rests.
    static REST: Mutex<()> = Mutex::new(());

    #[test]
    fn a_bitmap_rests() {
        let _one = REST.lock();
        let half = |b: &Bitmap| {
            b.erase(Color::WHITE);
            let mut w = b.write();
            w.bytes_mut()[..40_000].fill(7);
        };
        let packed = |b: &Bitmap| match &b.memory.pixels.read().resting {
            Some(Resting::Packed(p)) => Some(p.len()),
            _ => None,
        };
        let (plain, lent, used) = (
            Bitmap::new(ImageInfo::rgba(300, 200)).unwrap(),
            Bitmap::new(ImageInfo::rgba(300, 200)).unwrap(),
            Bitmap::new(ImageInfo::rgba(300, 200)).unwrap(),
        );
        [&plain, &lent, &used].into_iter().for_each(half);
        let address = lent.lock_pixels();
        lent.unlock_pixels();
        let generation = plain.generation();
        let reader = used.read();
        let before = plain.converted(*plain.info()).unwrap();
        // Other tests use the list at the same time, so a bitmap of theirs can hold a lock, but none of these.
        rest_bitmaps();
        assert!(packed(&plain).is_some_and(|len| len < 2000), "{:?}", packed(&plain));
        assert_eq!((packed(&lent), packed(&used)), (None, None));
        drop(reader);
        assert_eq!(plain.allocation(), 240_000);
        assert!(plain.same_as(&before) && packed(&plain).is_none());
        assert_eq!((lent.lock_pixels(), plain.generation()), (address, generation));
        rest_bitmaps();
        plain.write().bytes_mut()[0] = 1;
        assert_eq!((plain.read().bytes()[0], plain.read().bytes()[1]), (1, 7));
        // Noise stays as it is.
        let noise = Bitmap::new(ImageInfo::rgba(100, 100)).unwrap();
        let mut seed = 1u32;
        noise.write().bytes_mut().fill_with(|| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as u8
        });
        rest_bitmaps();
        assert_eq!(packed(&noise), None);
    }

    #[test]
    fn a_reader_keeps_its_pixels() {
        let b = Bitmap::new(ImageInfo::rgba(4, 1)).unwrap();
        b.erase(Color::WHITE);
        let before = b.read();
        // The same thread changes them, and nobody waits.
        b.erase(Color::BLACK);
        assert_eq!((before.bytes()[0], b.read().bytes()[0]), (255, 0));
        // Without a reader the memory stays the same.
        drop(before);
        let place = b.read().bytes().as_ptr();
        b.erase(Color::WHITE);
        assert_eq!(b.read().bytes().as_ptr(), place);
    }

    #[test]
    fn locked_pixels_stay_in_their_place() {
        let b = Bitmap::new(ImageInfo::rgba(4, 1)).unwrap();
        let old = b.read();
        let place = b.lock_pixels().cast_const();
        assert_ne!(old.bytes().as_ptr(), place, "who reads already keeps the old ones");
        let during = b.read();
        assert_ne!(during.bytes().as_ptr(), place);
        // Neither a change nor another lock moves them.
        b.erase(Color::WHITE);
        assert_eq!(b.lock_pixels().cast_const(), place);
        assert_eq!((old.bytes()[0], during.bytes()[0]), (0, 0));
        let generation = b.generation();
        (0..3).for_each(|_| b.unlock_pixels());
        assert_eq!((b.generation(), b.read().bytes().as_ptr()), (generation + 3, place));
    }

    #[test]
    fn noise_is_made_again() {
        let _one = REST.lock();
        fn noise() -> Option<Bitmap> {
            let b = Bitmap::new(ImageInfo::rgba(100, 100))?;
            let mut seed = 7u32;
            b.write().bytes_mut().fill_with(|| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (seed >> 16) as u8
            });
            Some(b)
        }
        let is_gone = |b: &Bitmap| matches!(b.memory.pixels.read().resting, Some(Resting::Origin(_)));
        let (kept, changed) = (noise().unwrap(), noise().unwrap());
        [&kept, &changed].into_iter().for_each(|b| b.set_origin(noise));
        changed.write().bytes_mut()[5] ^= 1;
        rest_bitmaps();
        assert!(is_gone(&kept) && !is_gone(&changed));
        assert!(kept.same_as(&noise().unwrap()) && !changed.same_as(&noise().unwrap()));
        assert!(!is_gone(&kept));
        // The first change after a rest has all the other pixels.
        rest_bitmaps();
        kept.write().bytes_mut()[5] ^= 1;
        assert!(kept.same_as(&changed));
    }

    #[test]
    fn conversion_keeps_colours() {
        let b = Bitmap::new(ImageInfo::rgba(5, 3)).unwrap();
        b.erase(Color::new(1.0, 0.5, 0.25, 0.5));
        let f = b.converted(ImageInfo::rgba(5, 3).with_format(PixelFormat::RgbaF16)).unwrap();
        let c = f.pixel(4, 2).unwrap();
        assert!((c.g - 0.5).abs() < 0.01 && (c.a - 0.5).abs() < 0.01, "{c:?}");
        let o = b.converted(ImageInfo::rgba(5, 3).with_format(PixelFormat::Rgb565)).unwrap();
        assert_eq!(o.info().alpha, AlphaType::Opaque);
        assert!(b.pixel(5, 0).is_none());
    }

    #[test]
    fn erase_fills_every_format() {
        use PixelFormat::*;
        for format in [Rgb565, Rgba4444, Rgba8888, Rgba1010102, RgbaF16] {
            let b = Bitmap::new(ImageInfo::rgba(9, 3).with_format(format)).unwrap();
            b.erase(Color::new(1.0, 0.0, 1.0, 1.0));
            let all = (0..27).map(|i| b.pixel(i % 9, i / 9).unwrap().to_argb());
            assert!(all.eq([0xffff00ff; 27]), "{format:?}");
        }
    }

    #[test]
    fn generation_and_sharing() {
        let b = Bitmap::new(ImageInfo::rgba(8, 8)).unwrap();
        let c = b.clone();
        let g = b.generation();
        c.erase(Color::WHITE);
        assert_ne!(b.generation(), g);
        assert!(b.shares_pixels(&c) && b.same_as(&c));
        assert_eq!(b.levels().len(), 3);
        assert_eq!(b.levels()[2].pixel(0, 0), Some(Color::WHITE));
        assert!(Bitmap::new(ImageInfo::rgba(1 << 20, 1 << 20)).is_none());
    }

    #[test]
    fn reconfigure_needs_room() {
        let mut b = Bitmap::new(ImageInfo::rgba(8, 8)).unwrap();
        assert!(b.reconfigure(ImageInfo::rgba(4, 16)));
        assert!(!b.reconfigure(ImageInfo::rgba(9, 9)));
        assert_eq!(b.byte_count(), 256);
        assert!(b.cropped(IRect::new(1, 1, 4, 4)).is_some());
        assert!(b.cropped(IRect::new(1, 1, 5, 4)).is_none());
    }
}
