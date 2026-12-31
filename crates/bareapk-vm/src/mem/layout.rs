//! Where the parts of the range lie.

use super::sys;
use crate::class::METHOD_SIZE;

/// Class data starts here. Lower offsets are never mapped, so a null reference that slips through faults.
pub const META_START: u32 = 0x0010_0000;
/// Objects start here. Small integers, resource numbers and opaque colours lie outside of the range of objects.
pub const HEAP_START: u32 = 0x1000_0000;
/// The heap cannot grow past this offset.
pub const HEAP_LIMIT: u32 = 0x3c00_0000;
/// Objects of the image of an app lie between here and the end of the heap. All others lie in front.
pub const APP_OBJECTS: u32 = 0x3b00_0000;
/// The [cards](super::cards): a byte for each part of the range with this many bytes as a power of two, from its start to the
/// end of the heap.
pub const CARDS_START: u32 = HEAP_LIMIT;
pub const CARD_SHIFT: u32 = 9;
const _: () = assert!(CARDS_START + (HEAP_LIMIT >> CARD_SHIFT) <= MARKS_START[1]);
const _: () = assert!(MARKS_START[1] + BITS_LEN <= LINES_START[0]);
/// Two tables with a bit for each line of the heap, for the collector too.
pub const LINES_START: [u32; 2] = [0x3cd0_0000, 0x3ce0_0000];
pub const LINES_LEN: u32 = (HEAP_LIMIT - HEAP_START) / super::heap::LINE / 8;
const _: () = assert!(LINES_START[1] + LINES_LEN <= SESSION_START && LINES_LEN <= 0x10_0000);
/// The tables of loaders and DEX files, which are different in each session.
pub const SESSION_START: u32 = 0x3d00_0000;
/// Words with the addresses of native code, which methods name by their offset.
pub const NATIVES_START: u32 = 0x3d10_0000;
pub const NATIVES_END: u32 = HEAT_START;
/// How often methods were called: 4 bytes for each [`METHOD_SIZE`] bytes of class data.
pub const HEAT_START: u32 = 0x3d40_0000;
/// A bit for each 8 bytes of the heap: those that say where objects start, and two tables with marks of the collector.
pub const STARTS_START: u32 = 0x3e40_0000;
pub const MARKS_START: [u32; 2] = [STARTS_START + BITS_LEN, 0x3c20_0000];
pub const BITS_LEN: u32 = (HEAP_LIMIT - HEAP_START) / 64;
const _: () = assert!(HEAT_START + (HEAP_START - META_START) / METHOD_SIZE * 4 <= STARTS_START);
const _: () = assert!(MARKS_START[0] + BITS_LEN <= FILES_START);
/// DEX files and their tables lie between here and [`CODE_START`].
pub const FILES_START: u32 = 0x4000_0000;
/// The part for files ends here in sessions with 32-bit guest code, which gets the rest of it.
pub const GUESTS_START: u32 = 0x8000_0000;
/// Machine code that was made ahead of time starts here: first that of the platform, then that of the app.
pub const CODE_START: u32 = 0xe000_0000;
pub const CODE_APP: u32 = 0xe200_0000;
/// Machine code that this process makes starts here.
pub const CODE_RUN: u32 = 0xe400_0000;
/// All code lies within 128 MB, which is as far as a call of each processor reaches.
pub const CODE_END: u32 = 0xe800_0000;
/// The entry of all methods that have no machine code. It leads to the interpreter.
pub const LEAVE: u32 = CODE_RUN;
/// Words that machine code writes: first those of code that was made ahead of time, then those of code of this process.
pub const CELLS_START: u32 = 0xf000_0000;
pub const CELLS_APP: u32 = 0xf040_0000;
pub const CELLS_RUN: u32 = 0xf080_0000;
pub const CELLS_END: u32 = 0xf100_0000;
/// All of what 32 bits can name is reserved, so a damaged reference faults and never reaches other memory. The range starts
/// at a multiple of its size, so everything in it finds the start from its own address.
pub const RESERVED: usize = 1 << 32;
/// Class data becomes usable in such steps, so that the counters for one fill whole pages.
pub const META_STEP: u32 = 1 << 20;
const _: () = assert!((META_STEP / METHOD_SIZE * 4).is_multiple_of(sys::PAGE as u32));
/// Room behind the range for the last field of the last object.
pub const GUARD: usize = sys::PAGE;

/// The start of the range that an address lies in.
#[inline(always)]
pub fn start_of(address: usize) -> usize {
    address & !(RESERVED - 1)
}
