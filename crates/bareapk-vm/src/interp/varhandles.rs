//! `VarHandle`: reads, writes and atomic changes of fields, array elements and views of bytes.

use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering::*};

use super::handles::{Shape, letter};
use crate::class::Class;
use crate::class::resolve::Call;
use crate::object::{ARRAY_LENGTH, Ref, array_data, shift_of};
use crate::{Env, Thrown};

/// What an access mode does. The memory order is always the strongest, which each mode allows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Get,
    Set,
    /// Returns whether it changed the value.
    CompareSet,
    /// Returns the value that was there.
    CompareExchange,
    Swap,
    Add,
    Or,
    And,
    Xor,
}

impl Mode {
    /// How many values a call has behind the coordinates.
    fn values(self) -> usize {
        match self {
            Mode::Get => 0,
            Mode::CompareSet | Mode::CompareExchange => 2,
            _ => 1,
        }
    }
}

/// The names of `VarHandle.AccessMode` in their order, which is that of the bits in `accessModesBitMask`.
const MODES: [(&str, Mode); 31] = [
    ("get", Mode::Get),
    ("set", Mode::Set),
    ("getVolatile", Mode::Get),
    ("setVolatile", Mode::Set),
    ("getAcquire", Mode::Get),
    ("setRelease", Mode::Set),
    ("getOpaque", Mode::Get),
    ("setOpaque", Mode::Set),
    ("compareAndSet", Mode::CompareSet),
    ("compareAndExchange", Mode::CompareExchange),
    ("compareAndExchangeAcquire", Mode::CompareExchange),
    ("compareAndExchangeRelease", Mode::CompareExchange),
    ("weakCompareAndSetPlain", Mode::CompareSet),
    ("weakCompareAndSet", Mode::CompareSet),
    ("weakCompareAndSetAcquire", Mode::CompareSet),
    ("weakCompareAndSetRelease", Mode::CompareSet),
    ("getAndSet", Mode::Swap),
    ("getAndSetAcquire", Mode::Swap),
    ("getAndSetRelease", Mode::Swap),
    ("getAndAdd", Mode::Add),
    ("getAndAddAcquire", Mode::Add),
    ("getAndAddRelease", Mode::Add),
    ("getAndBitwiseOr", Mode::Or),
    ("getAndBitwiseOrRelease", Mode::Or),
    ("getAndBitwiseOrAcquire", Mode::Or),
    ("getAndBitwiseAnd", Mode::And),
    ("getAndBitwiseAndRelease", Mode::And),
    ("getAndBitwiseAndAcquire", Mode::And),
    ("getAndBitwiseXor", Mode::Xor),
    ("getAndBitwiseXorRelease", Mode::Xor),
    ("getAndBitwiseXorAcquire", Mode::Xor),
];

/// Where a variable is.
struct Place {
    address: *mut u8,
    letter: u8,
    /// The bytes are in the order that this processor does not have.
    swapped: bool,
    /// The object with the variable. Null for memory outside of the heap.
    object: Ref,
}

/// A number of some size, changed in one step. Numbers are plain bits here.
trait Cell: Copy + PartialEq {
    unsafe fn load(p: *mut u8) -> Self;
    unsafe fn store(p: *mut u8, v: Self);
    /// The value that was there.
    unsafe fn exchange(p: *mut u8, old: Self, new: Self) -> Result<Self, Self>;
    fn flip(self) -> Self;
    fn cut(v: u64) -> Self;
    fn widen(self) -> u64;
}

macro_rules! cell {
    ($($t:ty, $atomic:ty;)*) => {$(
        impl Cell for $t {
            unsafe fn load(p: *mut u8) -> Self {
                // SAFETY: the caller passes an aligned variable of this size.
                unsafe { <$atomic>::from_ptr(p.cast()) }.load(SeqCst)
            }
            unsafe fn store(p: *mut u8, v: Self) {
                // SAFETY: as above.
                unsafe { <$atomic>::from_ptr(p.cast()) }.store(v, SeqCst)
            }
            unsafe fn exchange(p: *mut u8, old: Self, new: Self) -> Result<Self, Self> {
                // SAFETY: as above.
                unsafe { <$atomic>::from_ptr(p.cast()) }.compare_exchange(old, new, SeqCst, SeqCst)
            }
            fn flip(self) -> Self {
                self.swap_bytes()
            }
            fn cut(v: u64) -> Self {
                v as $t
            }
            fn widen(self) -> u64 {
                self.into()
            }
        }
    )*};
}
cell! { u8, AtomicU8; u16, AtomicU16; u32, AtomicU32; u64, AtomicU64; }

/// The sum of two raw values of a type.
fn add(letter: u8, a: u64, b: u64) -> u64 {
    match letter {
        b'F' => (f32::from_bits(a as u32) + f32::from_bits(b as u32)).to_bits().into(),
        b'D' => (f64::from_bits(a) + f64::from_bits(b)).to_bits(),
        _ => a.wrapping_add(b),
    }
}

/// # Safety
/// `p` names an aligned variable of the size of `T`.
unsafe fn access<T: Cell>(p: &Place, mode: Mode, values: &[u64]) -> u64 {
    let turn = |v: T| if p.swapped { v.flip() } else { v };
    let arg = |i: usize| turn(T::cut(values.get(i).copied().unwrap_or(0)));
    // SAFETY: passed on to the caller.
    unsafe {
        match mode {
            Mode::Get => turn(T::load(p.address)).widen(),
            Mode::Set => {
                T::store(p.address, arg(0));
                0
            }
            Mode::CompareSet => T::exchange(p.address, arg(0), arg(1)).is_ok().into(),
            Mode::CompareExchange => match T::exchange(p.address, arg(0), arg(1)) {
                Ok(v) | Err(v) => turn(v).widen(),
            },
            _ => {
                let by = values.first().copied().unwrap_or(0);
                let mut old = T::load(p.address);
                loop {
                    let was = turn(old).widen();
                    let new = match mode {
                        Mode::Swap => by,
                        Mode::Add => add(p.letter, was, by),
                        Mode::Or => was | by,
                        Mode::And => was & by,
                        _ => was ^ by,
                    };
                    match T::exchange(p.address, old, turn(T::cut(new))) {
                        Ok(_) => return was,
                        Err(now) => old = now,
                    }
                }
            }
        }
    }
}

/// Reads or writes a variable at any address, not in one step. Only plain access may do this.
///
/// # Safety
/// `p` names memory with `size` bytes.
unsafe fn access_bytes(p: &Place, size: usize, value: Option<u64>) -> u64 {
    // The first byte of the number is the one with the lowest address after this.
    let is_little = cfg!(target_endian = "little") != p.swapped;
    let place = |i: usize| p.address.wrapping_add(if is_little { i } else { size - 1 - i });
    let mut out = 0;
    for i in 0..size {
        // SAFETY: passed on to the caller.
        unsafe {
            match value {
                Some(v) => place(i).write((v >> (i * 8)) as u8),
                None => out |= u64::from(place(i).read()) << (i * 8),
            }
        }
    }
    out
}

/// Gives a raw value the sign that its type has.
fn signed(letter: u8, raw: u64) -> u64 {
    match letter {
        b'B' => raw as i8 as i32 as u32 as u64,
        b'S' => raw as i16 as i32 as u32 as u64,
        _ => raw,
    }
}

impl Env {
    /// Runs one of the methods of `VarHandle`. `values` has the coordinates and then the values, with the types that
    /// the call has.
    pub(super) fn use_var_handle(
        &self,
        handle: Ref,
        name: &str,
        shape: &Shape,
        values: &[u64],
    ) -> Result<u64, Thrown> {
        let Some(index) = MODES.iter().position(|m| m.0 == name) else {
            return Err(self.throw("java/lang/InternalError", &format!("VarHandle.{name}")));
        };
        let mode = MODES[index].1;
        let mask: i32 = self.field(handle, "accessModesBitMask")?;
        if mask >> index & 1 == 0 {
            return Err(self.throw("java/lang/UnsupportedOperationException", ""));
        }
        let var = self.class_static(self.field(handle, "varType")?);
        let mut coordinates: Vec<&'static Class> = Vec::with_capacity(2);
        for f in ["coordinateType0", "coordinateType1"] {
            let c: Ref = self.field(handle, f)?;
            if !c.is_null() {
                coordinates.push(self.class_static(c));
            }
        }
        let count = mode.values();
        if values.len() != coordinates.len() + count {
            let text = format!("{} arguments for VarHandle.{name}", coordinates.len() + count);
            return Err(self.throw_wrong_type(&text, &values.len().to_string()));
        }
        let wanted = coordinates.iter().copied().chain(std::iter::repeat_n(var, count));
        let mut given = Vec::with_capacity(values.len());
        // Each new box can lead to a collection, which does not look into `given`.
        let mut boxes = None;
        for ((v, from), to) in values.iter().zip(&shape.params).zip(wanted) {
            let value = self.adapt(*v, from, to)?;
            if from.is_primitive() && !to.is_primitive() {
                boxes.get_or_insert_with(|| self.ref_vec()).push(Ref::from_offset(value as u32));
            }
            given.push(value);
        }
        // `get` and `set` without an order.
        let is_plain = index < 2;
        let place = self.var_place(handle, var, &given, is_plain)?;
        let rest = &given[coordinates.len()..];
        if place.letter == b'L'
            && mode != Mode::Get
            && let Some(element) = self.class_of_static(place.object).element()
        {
            // The new value comes last. The array can be one of a class below that of the handle.
            let new = Ref::from_offset(rest.last().copied().unwrap_or(0) as u32);
            if !new.is_null() && !self.is_instance(new, element) {
                return Err(self.throw_store(new.offset(), place.object.offset()));
            }
        }
        let size = 1usize << shift_of(place.letter);
        // SAFETY: `var_place` checked that the variable exists, and that it is aligned if this matters.
        let raw = unsafe {
            match shift_of(place.letter) {
                _ if !(place.address as usize).is_multiple_of(size) => {
                    access_bytes(&place, size, (mode == Mode::Set).then(|| rest[0]))
                }
                0 => access::<u8>(&place, mode, rest),
                1 => access::<u16>(&place, mode, rest),
                2 => access::<u32>(&place, mode, rest),
                _ => access::<u64>(&place, mode, rest),
            }
        };
        if place.letter == b'L' && mode != Mode::Get {
            self.note_refs(place.object);
        }
        let result = match mode {
            Mode::Set => self.vm().primitive(b'V'),
            Mode::CompareSet => self.vm().primitive(b'Z'),
            _ => Some(var),
        };
        let result = result.expect("all primitive types exist");
        self.adapt(signed(letter(result), raw), result, shape.result)
    }

    fn var_place(
        &self,
        handle: Ref,
        var: &'static Class,
        given: &[u64],
        is_plain: bool,
    ) -> Result<Place, Thrown> {
        let class = self.class_of_static(handle);
        let object = Ref::from_offset(given.first().copied().unwrap_or(0) as u32);
        let index = given.get(1).copied().unwrap_or(0) as i32;
        let letter = letter(var);
        let null = || self.throw_null("the object of a VarHandle is null");
        let at = |object: Ref, offset: u32| {
            let address = self.at(object.offset() + offset);
            Place { address, letter, swapped: false, object }
        };
        match class.desc() {
            b"Ljava/lang/invoke/FieldVarHandle;" | b"Ljava/lang/invoke/StaticFieldVarHandle;" => {
                let raw: i64 = self.field(handle, "artField")?;
                let f = self.field_of_number(raw);
                let holder = if f.is_static() {
                    self.initialize(f.class_static())?;
                    f.class().object()
                } else {
                    object.non_null().ok_or_else(null)?
                };
                Ok(at(holder, f.offset))
            }
            b"Ljava/lang/invoke/ArrayElementVarHandle;" => {
                let array = object.non_null().ok_or_else(null)?;
                let len: i32 = self.load_at(array, ARRAY_LENGTH, Relaxed);
                if index as u32 >= len as u32 {
                    let text = format!("length={len}; index={index}");
                    return Err(self.throw("java/lang/ArrayIndexOutOfBoundsException", &text));
                }
                let shift = shift_of(letter);
                Ok(at(array, array_data(shift) + ((index as u32) << shift)))
            }
            b"Ljava/lang/invoke/ByteArrayViewVarHandle;" | b"Ljava/lang/invoke/ByteBufferViewVarHandle;" => {
                let object = object.non_null().ok_or_else(null)?;
                let size = 1i64 << shift_of(letter);
                let (start, len) = if self.class_of(object).is_array() {
                    (
                        self.at(object.offset() + array_data(0)),
                        i64::from(self.load_at::<i32>(object, ARRAY_LENGTH, Relaxed)),
                    )
                } else {
                    let limit: i32 = self.field(object, "limit")?;
                    let array: Ref = self.field(object, "hb")?;
                    let start = match array.non_null() {
                        Some(a) => self
                            .at(a.offset() + array_data(0))
                            .wrapping_offset(self.field::<i32>(object, "offset")? as isize),
                        None => self.field::<i64>(object, "address")? as usize as *mut u8,
                    };
                    (start, limit.into())
                };
                if index < 0 || i64::from(index) > len - size {
                    let text = format!("Index {index} out of bounds for length {}", (len - size + 1).max(0));
                    return Err(self.throw("java/lang/IndexOutOfBoundsException", &text));
                }
                let address = start.wrapping_add(index as usize);
                if !is_plain && !(address as usize).is_multiple_of(size as usize) {
                    return Err(self.throw_state(&format!("Misaligned access at index: {index}")));
                }
                let swapped = !self.field::<bool>(handle, "nativeByteOrder")?;
                Ok(Place { address, letter, swapped, object })
            }
            _ => {
                Err(self.throw("java/lang/InternalError", &format!("a VarHandle of class {}", class.name())))
            }
        }
    }
}

impl Env {
    /// Where machine code finds the variable of a handle on its own, for the call at the current place: from the start of the
    /// object, or for a static field from the start of the memory. None if the handle is for something else than a field, or
    /// if the call has other types than the handle, so that values would need a change.
    fn quick_variable(&self, handle: Ref) -> Option<u32> {
        let (insn, from) = (self.current_insn().ok()?, self.current_class());
        let method = self.resolve_method(from, insn.index, Call::Virtual).ok()?;
        let index = MODES.iter().position(|m| m.0 == method.name())?;
        let mask: i32 = self.field(handle, "accessModesBitMask").ok()?;
        let is_field = matches!(
            self.class_of_static(handle).desc(),
            b"Ljava/lang/invoke/FieldVarHandle;" | b"Ljava/lang/invoke/StaticFieldVarHandle;"
        );
        if method.class() != self.vm().known().var_handle || !is_field || mask >> index & 1 == 0 {
            return None;
        }
        let field = self.field_of_number(self.field(handle, "artField").ok()?);
        let var = self.class_static(self.field(handle, "varType").ok()?);
        let mode = MODES[index].1;
        let mut params = Vec::with_capacity(3);
        if !field.is_static() {
            params.push(self.class_static(self.field(handle, "coordinateType0").ok()?));
        }
        params.extend(std::iter::repeat_n(var, mode.values()));
        let result = match mode {
            Mode::Set => self.vm().primitive(b'V')?,
            Mode::CompareSet => self.vm().primitive(b'Z')?,
            _ => var,
        };
        if self.shape_of_proto(from, insn.proto).ok()? != (Shape { params, result }) {
            return None;
        }
        if !field.is_static() {
            return Some(field.offset);
        }
        // Before the class has started, the slow way starts it.
        field.class().is_initialized().then(|| field.class().object().offset() + field.offset)
    }

    /// Writes into a cell of machine code where the variable of a handle is, for the next calls at the current place: the
    /// handle in the low half, the place in the high half. If there is no quick way, the cell gets the number of no object.
    pub(crate) fn learn_variable(&self, handle: Ref, cell: u32) {
        const HOPELESS: u64 = 1;
        // An image has no references of machine code.
        if self.vm().makes_start_image() {
            return;
        }
        let place = if handle.is_null() { None } else { self.quick_variable(handle) };
        // The slow way throws what there is to throw.
        self.exception.set(Ref::NULL);
        let word = place.map_or(HOPELESS, |place| {
            // Another handle at the same place in the heap would be taken for this one.
            std::mem::forget(self.global(handle));
            u64::from(place) << 32 | u64::from(handle.offset())
        });
        // SAFETY: machine code passes a cell of its own, and all access to it is atomic.
        unsafe { AtomicU64::from_ptr(self.at(cell).cast()) }.store(word, Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;

    #[test]
    fn sums_follow_the_type() {
        assert_eq!(add(b'F', 1.5f32.to_bits().into(), 2.0f32.to_bits().into()), u64::from(3.5f32.to_bits()));
        assert_eq!(add(b'I', 7, u64::from(-9i32 as u32)) as u32 as i32, -2);
        assert_eq!(signed(b'B', 0xff) as u32 as i32, -1);
        assert_eq!(Value::from_raw(b'C', signed(b'C', 0xffff)), Value::Char(0xffff));
    }

    #[test]
    fn each_mode_has_one_bit() {
        assert_eq!(MODES.iter().position(|m| m.0 == "getAndBitwiseXorAcquire"), Some(30));
    }
}
