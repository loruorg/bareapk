//! References and the values that Java code works with.

use std::fmt;
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

/// A reference to a Java object, or null.
///
/// Objects never move, and the collector looks for references on the stacks of all threads. So a `Ref` in a local
/// variable or in an argument keeps its object alive without any guard. A `Ref` inside of a `Box`, a `Vec`, a `Mutex`
/// or a struct on the Rust heap does not: use [`Global`](crate::Global), [`Weak`](crate::Weak) or
/// [`RefVec`](crate::RefVec) there.
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Ref(u32);

impl Ref {
    pub const NULL: Ref = Ref(0);

    #[inline(always)]
    pub fn is_null(self) -> bool {
        self.0 == 0
    }

    /// None for null.
    #[inline(always)]
    pub fn non_null(self) -> Option<Ref> {
        if self.0 == 0 { None } else { Some(self) }
    }

    /// The place of the object in the range of the runtime, for machine code and for JNI.
    #[inline(always)]
    pub fn offset(self) -> u32 {
        self.0
    }

    /// The opposite of [`offset`](Self::offset).
    #[inline(always)]
    pub fn from_offset(offset: u32) -> Ref {
        Ref(offset)
    }
}

impl fmt::Debug for Ref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_null() { f.write_str("null") } else { write!(f, "@{:x}", self.0) }
    }
}

/// Offset of the class word in each object. It holds the offset of a [`Class`](crate::Class), not a reference.
pub const CLASS_WORD: u32 = 0;
/// Offset of the word for monitors.
pub const LOCK_WORD: u32 = 4;
/// Offset of the length of an array.
pub const ARRAY_LENGTH: u32 = 8;
/// Offset of `String.count`: twice the length, plus one if the text has 16-bit units.
pub const STRING_COUNT: u32 = 8;
pub const STRING_HASH: u32 = 12;
/// Offset of the text of a string.
pub const STRING_DATA: u32 = 16;

/// Offset of the first element of an array whose elements have `1 << shift` bytes.
#[inline(always)]
pub const fn array_data(shift: u32) -> u32 {
    if shift == 3 { 16 } else { 12 }
}

mod sealed {
    pub trait Sealed {}
}

/// The Rust types that stand for a Java type one to one: `bool`, `i8`, `u16` (`char`), `i16`, `i32`, `i64`, `f32`,
/// `f64` and [`Ref`].
pub trait JavaType: Copy + PartialEq + fmt::Debug + sealed::Sealed + 'static {
    /// The letter of the type in descriptors. References have `L`.
    const LETTER: u8;
    /// An element of an array has `1 << SHIFT` bytes.
    const SHIFT: u32;
    const ZERO: Self;

    /// The value as the interpreter keeps it: 32-bit values in the low half.
    fn to_raw(self) -> u64;
    fn from_raw(raw: u64) -> Self;

    /// # Safety
    /// `p` is aligned and points to a field or an element of this size in the heap.
    unsafe fn load(p: *const u8, order: Ordering) -> Self;
    /// # Safety
    /// As for [`load`](Self::load).
    unsafe fn store(p: *mut u8, value: Self, order: Ordering);
}

macro_rules! java_type {
    ($t:ty, $letter:literal, $shift:literal, $atomic:ty, $bits:ty, $to:expr, $from:expr, $raw:expr, $unraw:expr) => {
        impl sealed::Sealed for $t {}
        impl JavaType for $t {
            const LETTER: u8 = $letter;
            const SHIFT: u32 = $shift;
            const ZERO: Self = $from(0);

            #[inline(always)]
            fn to_raw(self) -> u64 {
                $raw(self)
            }
            #[inline(always)]
            fn from_raw(raw: u64) -> Self {
                $unraw(raw)
            }
            #[inline(always)]
            unsafe fn load(p: *const u8, order: Ordering) -> Self {
                // SAFETY: the caller passes an aligned place in the heap, which is only accessed by atomics.
                $from(unsafe { <$atomic>::from_ptr(p.cast_mut().cast()) }.load(order))
            }
            #[inline(always)]
            unsafe fn store(p: *mut u8, value: Self, order: Ordering) {
                // Whoever finds a reference must see the object behind it complete.
                let order = if $letter == b'L' && matches!(order, Ordering::Relaxed) {
                    Ordering::Release
                } else {
                    order
                };
                // SAFETY: as above.
                unsafe { <$atomic>::from_ptr(p.cast()) }.store($to(value), order)
            }
        }
    };
}

const fn same<T: Copy>(v: T) -> T {
    v
}

java_type!(bool, b'Z', 0, AtomicU8, u8, |v| v as u8, zero_bool, |v| v as u64, |r| r as u32 != 0);
java_type!(i8, b'B', 0, AtomicU8, u8, |v| v as u8, u8_i8, |v| v as i32 as u32 as u64, |r| r as i8);
java_type!(u16, b'C', 1, AtomicU16, u16, same, same, |v| v as u64, |r| r as u16);
java_type!(i16, b'S', 1, AtomicU16, u16, |v| v as u16, u16_i16, |v| v as i32 as u32 as u64, |r| r as i16);
java_type!(i32, b'I', 2, AtomicU32, u32, |v| v as u32, u32_i32, |v| v as u32 as u64, |r| r as i32);
java_type!(i64, b'J', 3, AtomicU64, u64, |v| v as u64, u64_i64, |v| v as u64, |r| r as i64);
java_type!(
    f32,
    b'F',
    2,
    AtomicU32,
    u32,
    f32::to_bits,
    f32::from_bits,
    |v: f32| u64::from(v.to_bits()),
    |r| { f32::from_bits(r as u32) }
);
java_type!(f64, b'D', 3, AtomicU64, u64, f64::to_bits, f64::from_bits, f64::to_bits, f64::from_bits);
java_type!(Ref, b'L', 2, AtomicU32, u32, Ref::offset, Ref, |v: Ref| u64::from(v.0), |r| Ref(r as u32));

const fn zero_bool(v: u8) -> bool {
    v != 0
}
const fn u8_i8(v: u8) -> i8 {
    v as i8
}
const fn u16_i16(v: u16) -> i16 {
    v as i16
}
const fn u32_i32(v: u32) -> i32 {
    v as i32
}
const fn u64_i64(v: u64) -> i64 {
    v as i64
}

/// The size of an element of an array as a power of two, for the letter of its type.
pub(crate) fn shift_of(letter: u8) -> u32 {
    match letter {
        b'Z' | b'B' => 0,
        b'C' | b'S' => 1,
        b'J' | b'D' => 3,
        _ => 2,
    }
}

/// A value of any Java type.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Value {
    Void,
    Boolean(bool),
    Byte(i8),
    Char(u16),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Ref(Ref),
}

impl Value {
    /// The letter of the type in descriptors, `V` for no value.
    pub fn letter(&self) -> u8 {
        match self {
            Value::Void => b'V',
            Value::Boolean(_) => b'Z',
            Value::Byte(_) => b'B',
            Value::Char(_) => b'C',
            Value::Short(_) => b'S',
            Value::Int(_) => b'I',
            Value::Long(_) => b'J',
            Value::Float(_) => b'F',
            Value::Double(_) => b'D',
            Value::Ref(_) => b'L',
        }
    }

    pub fn to_raw(self) -> u64 {
        match self {
            Value::Void => 0,
            Value::Boolean(v) => v.to_raw(),
            Value::Byte(v) => v.to_raw(),
            Value::Char(v) => v.to_raw(),
            Value::Short(v) => v.to_raw(),
            Value::Int(v) => v.to_raw(),
            Value::Long(v) => v.to_raw(),
            Value::Float(v) => v.to_raw(),
            Value::Double(v) => v.to_raw(),
            Value::Ref(v) => v.to_raw(),
        }
    }

    /// The value of a raw word for the letter of a type.
    pub fn from_raw(letter: u8, raw: u64) -> Value {
        match letter {
            b'V' => Value::Void,
            b'Z' => Value::Boolean(JavaType::from_raw(raw)),
            b'B' => Value::Byte(JavaType::from_raw(raw)),
            b'C' => Value::Char(JavaType::from_raw(raw)),
            b'S' => Value::Short(JavaType::from_raw(raw)),
            b'I' => Value::Int(JavaType::from_raw(raw)),
            b'J' => Value::Long(JavaType::from_raw(raw)),
            b'F' => Value::Float(JavaType::from_raw(raw)),
            b'D' => Value::Double(JavaType::from_raw(raw)),
            _ => Value::Ref(JavaType::from_raw(raw)),
        }
    }

    /// Zero, false or null.
    pub fn zero(letter: u8) -> Value {
        Value::from_raw(letter, 0)
    }

    /// The reference, or None if the value is a primitive.
    pub fn as_ref(self) -> Option<Ref> {
        if let Value::Ref(r) = self { Some(r) } else { None }
    }
}

macro_rules! value_from {
    ($($t:ty => $v:ident),*) => {
        $(impl From<$t> for Value {
            fn from(v: $t) -> Value {
                Value::$v(v)
            }
        })*
    };
}
value_from!(bool => Boolean, i8 => Byte, u16 => Char, i16 => Short, i32 => Int, i64 => Long, f32 => Float,
    f64 => Double, Ref => Ref);
impl From<()> for Value {
    fn from((): ()) -> Value {
        Value::Void
    }
}
