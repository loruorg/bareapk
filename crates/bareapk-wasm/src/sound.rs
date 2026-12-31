//! The sound of a web page. A page cannot call the program at the right moment, so a thread fills a ring in memory, and the page
//! empties it. The page has the other side in `site/src/demo/host/sound-worklet.ts`.

use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

use bareapk_media::device::{Device, Fill, NoDevice};

/// Frames in the ring, a power of two.
const FRAMES: u32 = 4096;
/// Frames that are ready for the page. More of them are heard later, and with less of them a busy computer has gaps.
const AHEAD: u32 = 2048;
/// Frames that are asked for at once.
const BLOCK: usize = 256;
/// Between two looks at the ring.
const REST: Duration = Duration::from_millis(4);

/// A page that plays takes frames each few milliseconds.
const PATIENCE: Duration = Duration::from_millis(500);

/// What both sides know. The page reads and writes it with the atomic operations of its language.
#[repr(C, align(64))]
struct Ring {
    rate: AtomicI32,
    /// Not 0 while the program has a loudspeaker.
    is_open: AtomicI32,
    /// Frames that the program has written, and frames that the page has taken.
    written: AtomicU32,
    taken: AtomicU32,
    /// Not 0 while the page plays. It writes it.
    is_heard: AtomicI32,
    more: [AtomicI32; 11],
    /// Two channels as `f32`, one after the other.
    samples: [AtomicU32; 2 * FRAMES as usize],
}

static RING: Ring = Ring {
    rate: AtomicI32::new(0),
    is_open: AtomicI32::new(0),
    written: AtomicU32::new(0),
    taken: AtomicU32::new(0),
    is_heard: AtomicI32::new(0),
    more: [const { AtomicI32::new(0) }; 11],
    samples: [const { AtomicU32::new(0) }; 2 * FRAMES as usize],
};

mod page {
    #[link(wasm_import_module = "bareapk")]
    unsafe extern "C" {
        /// Tells where the ring is when the program begins to play, and 0 when it ends.
        pub fn sound(at: *const u8);
    }
}

fn tell(at: *const u8) {
    // SAFETY: the page keeps the number and reads nothing during the call.
    unsafe { page::sound(at) };
}

struct Open;

impl Device for Open {
    fn is_lost(&self) -> bool {
        false
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        RING.is_open.store(0, Ordering::Release);
        tell(std::ptr::null());
    }
}

pub fn open(rate: u32, fill: Fill) -> Result<Box<dyn Device>, NoDevice> {
    if RING.is_open.swap(1, Ordering::AcqRel) != 0 {
        return Err(NoDevice("another part of the app plays".into()));
    }
    RING.rate.store(rate as i32, Ordering::Release);
    let open = Open;
    bareapk_mem::spawn("speaker", bareapk_mem::STACK, move || play(rate, fill))
        .map_err(|error| NoDevice(error.to_string()))?;
    tell((&raw const RING).cast());
    Ok(Box::new(open))
}

fn play(rate: u32, mut fill: Fill) {
    let mut block = [[0.0f32; 2]; BLOCK];
    let mut next = Instant::now();
    let mut last = (RING.taken.load(Ordering::Relaxed), Instant::now());
    while RING.is_open.load(Ordering::Acquire) != 0 {
        let written = RING.written.load(Ordering::Relaxed);
        if RING.is_heard.load(Ordering::Acquire) == 0 {
            // Nobody takes the frames now, but their time goes on, and apps wait for the end of a sound.
            RING.taken.store(written, Ordering::Release);
            let now = Instant::now();
            if next > now {
                sleep(next - now);
            } else {
                next = now;
            }
            next += Duration::from_secs(1) * BLOCK as u32 / rate.max(1);
            fill(&mut block);
            continue;
        }
        let taken = RING.taken.load(Ordering::Acquire);
        if taken != last.0 {
            last = (taken, Instant::now());
        }
        if written.wrapping_sub(taken) > AHEAD - BLOCK as u32 {
            if last.1.elapsed() > PATIENCE {
                // The device of the page has stopped without a word. The page writes this again with its next frames.
                RING.is_heard.store(0, Ordering::Release);
            }
            sleep(REST);
            continue;
        }
        fill(&mut block);
        for (i, frame) in (0u32..).zip(&block) {
            let at = 2 * (written.wrapping_add(i) % FRAMES) as usize;
            RING.samples[at].store(frame[0].to_bits(), Ordering::Relaxed);
            RING.samples[at + 1].store(frame[1].to_bits(), Ordering::Relaxed);
        }
        RING.written.store(written.wrapping_add(BLOCK as u32), Ordering::Release);
        next = Instant::now();
    }
}
