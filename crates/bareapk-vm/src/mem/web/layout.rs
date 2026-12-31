//! Where the parts of the range lie in a browser. There is one memory, and the range starts at its first byte, so the number
//! of an object is its address. The program itself lies in front, and what it allocates behind the range.

use crate::class::METHOD_SIZE;

/// Class data starts here. The program begins with this much memory, so nothing of its own can lie behind it.
pub const META_START: u32 = 0x0100_0000;
/// Objects start here. Small integers, resource numbers and opaque colours lie outside of the range of objects.
pub const HEAP_START: u32 = 0x0300_0000;
/// The heap cannot grow past this offset.
pub const HEAP_LIMIT: u32 = 0x0900_0000;
/// Nobody makes images of apps here, so this part is small.
pub const APP_OBJECTS: u32 = 0x08f0_0000;
/// The [cards](super::cards): a byte for each part of the range with this many bytes as a power of two, from its start to the
/// end of the heap.
pub const CARDS_START: u32 = HEAP_LIMIT;
pub const CARD_SHIFT: u32 = 9;
const _: () = assert!(CARDS_START + (HEAP_LIMIT >> CARD_SHIFT) <= MARKS_START[1]);
const _: () = assert!(MARKS_START[1] + BITS_LEN <= LINES_START[0]);
/// Two tables with a bit for each line of the heap, for the collector too.
pub const LINES_START: [u32; 2] = [0x0930_0000, 0x0932_0000];
pub const LINES_LEN: u32 = (HEAP_LIMIT - HEAP_START) / super::heap::LINE / 8;
const _: () = assert!(LINES_START[0] + LINES_LEN <= LINES_START[1]);
const _: () = assert!(LINES_START[1] + LINES_LEN <= SESSION_START);
/// The tables of loaders and DEX files, which are different in each session.
pub const SESSION_START: u32 = 0x0940_0000;
/// Words with the addresses of native code, which methods name by their offset.
pub const NATIVES_START: u32 = 0x0950_0000;
pub const NATIVES_END: u32 = HEAT_START;
/// How often methods were called: 4 bytes for each [`METHOD_SIZE`] bytes of class data.
pub const HEAT_START: u32 = 0x0960_0000;
/// A bit for each 8 bytes of the heap: those that say where objects start, and two tables with marks of the collector.
pub const STARTS_START: u32 = 0x0980_0000;
pub const MARKS_START: [u32; 2] = [STARTS_START + BITS_LEN, 0x0910_0000];
pub const BITS_LEN: u32 = (HEAP_LIMIT - HEAP_START) / 64;
const _: () = assert!(HEAT_START + (HEAP_START - META_START) / METHOD_SIZE * 4 <= STARTS_START);
const _: () = assert!(MARKS_START[0] + BITS_LEN <= FILES_START);
/// DEX files and their tables lie between here and [`CODE_START`].
pub const FILES_START: u32 = 0x09c0_0000;
/// No guest code runs here, so files get all of their part.
pub const GUESTS_START: u32 = CODE_START;
/// Nobody makes machine code here. The numbers of these parts only have to be different from all others.
pub const CODE_START: u32 = 0x0f80_0000;
pub const CODE_APP: u32 = 0x0f90_0000;
pub const CODE_RUN: u32 = 0x0fa0_0000;
pub const CODE_END: u32 = 0x0fb0_0000;
/// The entry of all methods that have no machine code. It leads to the interpreter.
pub const LEAVE: u32 = CODE_RUN;
pub const CELLS_START: u32 = 0x0fb0_0000;
pub const CELLS_APP: u32 = 0x0fb4_0000;
pub const CELLS_RUN: u32 = 0x0fb8_0000;
pub const CELLS_END: u32 = 0x0fc0_0000;
/// The end of the range. What the program allocates later lies behind it.
pub const RESERVED: usize = CELLS_END as usize;
/// Memory goes on behind the range.
pub const GUARD: usize = 0;
/// Class data becomes usable in such steps, so that the counters for one fill whole pages.
pub const META_STEP: u32 = 1 << 20;

/// The start of the range that an address lies in.
#[inline(always)]
pub fn start_of(_address: usize) -> usize {
    0
}
