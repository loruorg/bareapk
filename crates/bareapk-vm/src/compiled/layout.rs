//! Where machine code finds things. All numbers are bytes.

use std::mem::offset_of;

use crate::Env;
use crate::class::{Class, Method, VTABLE};
use crate::interp::frame::{COMPILED, Frame};
use crate::mem::heap::Bump;
use crate::mem::space;

pub use crate::class::DISPLAY;
pub use crate::object::{
    ARRAY_LENGTH, CLASS_WORD, LOCK_WORD, STRING_COUNT, STRING_DATA, array_data, shift_of,
};

/// In [`Env`]: the start of the memory that references count from.
pub const ENV_BASE: i32 = offset_of!(Env, base) as i32;
/// 32 bits. Not zero if the thread must call [`STOP`](super::helper::STOP).
pub const ENV_POLL: i32 = offset_of!(Env, poll) as i32;
/// The pending exception, or zero.
pub const ENV_EXCEPTION: i32 = offset_of!(Env, exception) as i32;
/// The address of the youngest frame.
pub const ENV_FRAME: i32 = offset_of!(Env, frame) as i32;
/// The lowest address that the stack pointer may have when a method starts.
pub const ENV_FLOOR: i32 = offset_of!(Env, floor) as i32;
/// The next free place for objects, and where the free places end.
pub const ENV_FREE: i32 = (offset_of!(Env, bump) + offset_of!(Bump, cur)) as i32;
pub const ENV_FREE_END: i32 = (offset_of!(Env, bump) + offset_of!(Bump, end)) as i32;

pub const FRAME_SIZE: u32 = size_of::<Frame>() as u32;
pub const FRAME_PREV: i32 = offset_of!(Frame, prev) as i32;
pub const FRAME_METHOD: i32 = offset_of!(Frame, method) as i32;
/// 64 bits: the number of the site.
pub const FRAME_SITE: i32 = offset_of!(Frame, pc) as i32;
/// The address of the [`CompiledCode`](super::CompiledCode).
pub const FRAME_CODE: i32 = offset_of!(Frame, tables) as i32;
/// 32 bits.
pub const FRAME_FLAGS: i32 = offset_of!(Frame, flags) as i32;
/// 32 bits, zero.
pub const FRAME_LOCK: i32 = offset_of!(Frame, lock) as i32;
/// What `FRAME_FLAGS` must have.
pub const FRAME_IS_COMPILED: u32 = COMPILED;
/// The registers of an activation of the interpreter, 32 bits each.
pub const FRAME_REGISTERS: i32 = size_of::<Frame>() as i32;

/// In a method: the address of its machine code, or zero.
pub const METHOD_ENTRY: i32 = offset_of!(Method, compiled) as i32;

/// In a class: 8 bits, [`CLASS_READY`] after its static initializer.
pub const CLASS_STATUS: i32 = offset_of!(Class, status) as i32;
pub const CLASS_READY: i64 = crate::class::Status::Initialized as i64;
/// The numbers of its superclasses by their depth, 32 bits each.
pub const CLASS_SUPERS: i32 = offset_of!(Class, display) as i32;
/// The address of the class of the elements.
pub const CLASS_COMPONENT: i32 = offset_of!(Class, component) as i32;
/// The offsets of the methods in the table, 32 bits each.
pub const CLASS_TABLE: i32 = VTABLE as i32;

/// Objects start here, and each bit of [`Vm::starts`](crate::Vm::starts) stands for 8 bytes from here on.
pub const HEAP_START: u32 = space::HEAP_START;
