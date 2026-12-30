//! Where machine code finds things. All numbers are bytes.

use std::mem::offset_of;

use crate::Env;
use crate::class::{Class, Method, VTABLE};
use crate::interp::frame::{Frame, MACHINE};
use crate::mem::heap::Bump;
use crate::mem::space;
use crate::registry::NativeCode;

pub use crate::class::DISPLAY;
pub use crate::object::{
    ARRAY_LENGTH, CLASS_WORD, LOCK_WORD, STRING_COUNT, STRING_DATA, array_data, shift_of,
};

/// In [`Env`]: the start of the memory that references count from.
pub const ENV_BASE: i32 = offset_of!(Env, base) as i32;
/// The address of the table with the functions in [`helper`](super::helper).
pub const ENV_HELPERS: i32 = offset_of!(Env, helpers) as i32;
/// The address of the table that has a bit for the start of each object.
pub const ENV_STARTS: i32 = offset_of!(Env, starts) as i32;
/// 32 bits. Not zero if the thread must call [`STOP`](super::helper::STOP).
pub const ENV_POLL: i32 = offset_of!(Env, poll) as i32;
/// 32 bits: the `java.lang.Thread` object. It never changes while Java code runs.
pub const ENV_PEER: i32 = offset_of!(Env, peer) as i32;
/// The pending exception, or zero.
pub const ENV_EXCEPTION: i32 = offset_of!(Env, exception) as i32;
/// The address of the youngest record of an activation.
pub const ENV_FRAME: i32 = offset_of!(Env, frame) as i32;
/// 64 bits. A method whose stack pointer is not above this address when it starts must call
/// [`START`](super::helper::START).
pub const ENV_GUARD: i32 = offset_of!(Env, guard) as i32;
/// The next free place for objects, and where the free places end.
pub const ENV_FREE: i32 = (offset_of!(Env, bump) + offset_of!(Bump, cur)) as i32;
pub const ENV_FREE_END: i32 = (offset_of!(Env, bump) + offset_of!(Bump, end)) as i32;

/// The record of a native method that machine code calls on its own.
pub const FRAME_SIZE: u32 = size_of::<Frame>() as u32;
/// The youngest record before.
pub const FRAME_PREV: i32 = offset_of!(Frame, prev) as i32;
/// The address of the native method.
pub const FRAME_METHOD: i32 = offset_of!(Frame, method) as i32;
/// 64 bits: the number of the unit in the high half and the site in the low half.
pub const FRAME_SITE: i32 = offset_of!(Frame, pc) as i32;
/// The frame pointer of the machine code.
pub const FRAME_POINTER: i32 = offset_of!(Frame, tables) as i32;
/// 64 bits: [`FRAME_FROM_CODE`].
pub const FRAME_FLAGS: i32 = offset_of!(Frame, flags) as i32;
pub const FRAME_FROM_CODE: i64 = MACHINE as i64;
const _: () =
    assert!(offset_of!(Frame, lock) == offset_of!(Frame, flags) + 4 && cfg!(target_endian = "little"));
/// The arguments of a native method, 32 bits each.
pub const FRAME_REGISTERS: i32 = size_of::<Frame>() as i32;

/// In a method, 32 bits: the offset of its machine code. Without any, it is that of code that leads to the interpreter.
pub const METHOD_ENTRY: i32 = offset_of!(Method, compiled) as i32;
/// In a native method, 32 bits: the offset of the word that has the address of its [`NativeCode`].
pub const METHOD_NATIVE: i32 = offset_of!(Method, native) as i32;
/// In a [`NativeCode`]: the function `extern "C" fn(data, &Env, &Method, words: *const u32) -> u64`, and its first argument.
pub const NATIVE_CALL: i32 = NativeCode::CALL as i32;
pub const NATIVE_DATA: i32 = NativeCode::DATA as i32;

/// In a class: 8 bits, [`CLASS_READY`] after its static initializer.
pub const CLASS_STATUS: i32 = offset_of!(Class, status) as i32;
pub const CLASS_READY: i64 = crate::class::Status::Initialized as i64;
/// 32 bits: the bytes of an object, if `new` needs nothing but memory. Else zero. It changes once.
pub const CLASS_QUICK_SIZE: i32 = offset_of!(Class, quick_size) as i32;
/// 32 bits: its `Class` object.
pub const CLASS_OBJECT: i32 = offset_of!(Class, mirror) as i32;
/// The numbers of its superclasses by their depth, 32 bits each.
pub const CLASS_SUPERS: i32 = offset_of!(Class, display) as i32;
/// 32 bits: the number of the class of the elements.
pub const CLASS_COMPONENT: i32 = offset_of!(Class, component) as i32;
/// The offsets of the methods in the table, 32 bits each.
pub const CLASS_TABLE: i32 = VTABLE as i32;

/// The byte that notes a store of a reference is this far from the start of the memory, plus the place of the object shifted
/// to the right by [`CARD_SHIFT`].
pub const CARDS_START: u32 = space::CARDS_START;
pub const CARD_SHIFT: u32 = space::CARD_SHIFT;

/// Objects start here, and each bit of the table at [`ENV_STARTS`] stands for 8 bytes from here on.
pub const HEAP_START: u32 = space::HEAP_START;
