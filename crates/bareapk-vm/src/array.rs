//! Java arrays.

use std::marker::PhantomData;
use std::sync::atomic::Ordering::{Relaxed, Release};

use crate::class::Class;
use crate::object::{ARRAY_LENGTH, JavaType, Ref, array_data};
use crate::{Env, Thrown};

/// The elements of a Java array, in place. Other threads can change them at any time, as in Java.
#[derive(Clone, Copy)]
pub struct Elements<'a, T> {
    data: *mut u8,
    len: usize,
    env: &'a Env,
    array: Ref,
    _type: PhantomData<T>,
}

impl<T: JavaType> Elements<'_, T> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// # Panics
    /// If `i` is not below [`len`](Self::len).
    #[inline]
    pub fn get(&self, i: usize) -> T {
        assert!(i < self.len, "index {i} of an array with {} elements", self.len);
        // SAFETY: the index is in the array.
        unsafe { T::load(self.data.add(i << T::SHIFT), Relaxed) }
    }

    /// Stores an element. A reference must have the type of the elements.
    ///
    /// # Panics
    /// If `i` is not below [`len`](Self::len).
    #[inline]
    pub fn set(&self, i: usize, value: T) {
        assert!(i < self.len, "index {i} of an array with {} elements", self.len);
        // SAFETY: the index is in the array.
        unsafe { T::store(self.data.add(i << T::SHIFT), value, Relaxed) }
        self.note_refs();
    }

    pub fn iter(&self) -> impl Iterator<Item = T> + '_ {
        (0..self.len).map(|i| self.get(i))
    }

    /// The address of the first element. It stays valid as long as the array lives.
    pub fn as_ptr(&self) -> *mut T {
        self.data.cast()
    }

    /// Copies elements out, from `start` on.
    ///
    /// # Panics
    /// If the array is too short.
    pub fn read(&self, start: usize, out: &mut [T]) {
        assert!(start <= self.len && out.len() <= self.len - start, "range outside of the array");
        // `bool` needs a test of each byte, because Java code can leave other values than 0 and 1.
        if T::LETTER == b'Z' {
            out.iter_mut().enumerate().for_each(|(i, o)| *o = self.get(start + i));
            return;
        }
        // SAFETY: the range is in the array, and `out` is no part of the heap.
        unsafe {
            std::ptr::copy_nonoverlapping(self.data.cast::<T>().add(start), out.as_mut_ptr(), out.len())
        }
    }

    /// Copies elements in, from `start` on.
    ///
    /// # Panics
    /// If the array is too short.
    pub fn write(&self, start: usize, values: &[T]) {
        assert!(start <= self.len && values.len() <= self.len - start, "range outside of the array");
        if T::LETTER == b'L' {
            // Whoever finds a reference must see the object behind it complete.
            std::sync::atomic::fence(Release);
        }
        // SAFETY: as above.
        unsafe {
            std::ptr::copy_nonoverlapping(values.as_ptr(), self.data.cast::<T>().add(start), values.len())
        }
        self.note_refs();
    }

    #[inline(always)]
    fn note_refs(&self) {
        if T::LETTER == b'L' {
            self.env.note_refs(self.array);
        }
    }

    pub fn to_vec(&self) -> Vec<T> {
        let mut out = vec![T::ZERO; self.len];
        self.read(0, &mut out);
        out
    }

    /// The elements as a slice, for code that needs one and works on large arrays.
    ///
    /// # Safety
    /// No thread writes to the array while the slice exists.
    pub unsafe fn as_slice(&self) -> &[T] {
        // A slice can go to the system.
        self.env.vm().bring_back(self.data.cast(), self.len * size_of::<T>());
        // SAFETY: the elements are in the heap, and the caller keeps writers away.
        unsafe { std::slice::from_raw_parts(self.data.cast(), self.len) }
    }

    /// The elements as a slice that can be changed.
    ///
    /// # Panics
    /// For references, because the collector must hear of each store.
    ///
    /// # Safety
    /// No other code reads or writes the array while the slice exists.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn as_mut_slice(&self) -> &mut [T] {
        assert!(T::LETTER != b'L', "references are stored one by one");
        self.env.vm().bring_back(self.data.cast(), self.len * size_of::<T>());
        // SAFETY: the elements are in the heap, and the caller has them alone.
        unsafe { std::slice::from_raw_parts_mut(self.data.cast(), self.len) }
    }
}

impl Env {
    /// The number of elements.
    ///
    /// # Panics
    /// If `array` is null or no array.
    pub fn array_len(&self, array: Ref) -> usize {
        assert!(self.class_of(array).is_array(), "{array:?} is not an array");
        self.load_at::<i32>(array, ARRAY_LENGTH, Relaxed) as usize
    }

    /// Makes an array of a primitive type, full of zeros.
    pub fn new_array<T: JavaType>(&self, len: usize) -> Result<Ref, Thrown> {
        let element = match self.vm().primitive(T::LETTER) {
            Some(c) => c,
            None => self.vm().known().object,
        };
        self.alloc_array(self.array_of(element)?, i32::try_from(len).unwrap_or(i32::MAX))
    }

    /// Makes an array for references, full of null.
    pub fn new_object_array(&self, element: &Class, len: usize) -> Result<Ref, Thrown> {
        let class = self.array_of(self.keep_class(element))?;
        self.alloc_array(class, i32::try_from(len).unwrap_or(i32::MAX))
    }

    /// Makes an array of a primitive type with these elements.
    pub fn new_array_from<T: JavaType>(&self, values: &[T]) -> Result<Ref, Thrown> {
        let array = self.new_array::<T>(values.len())?;
        self.elements::<T>(array)?.write(0, values);
        Ok(array)
    }

    /// Makes a `String[]`.
    pub fn new_string_array<S: AsRef<str>>(&self, values: &[S]) -> Result<Ref, Thrown> {
        let array = self.new_object_array(self.vm().known().string, values.len())?;
        for (i, v) in values.iter().enumerate() {
            let s = self.new_string(v.as_ref())?;
            self.store_at(array, array_data(2) + i as u32 * 4, s, Relaxed);
        }
        Ok(array)
    }

    /// The elements of an array in place: `env.elements::<i8>(bytes)?`. The type must be that of the array, with
    /// [`Ref`] for each array of objects. Throws `NullPointerException` for null.
    pub fn elements<T: JavaType>(&self, array: Ref) -> Result<Elements<'_, T>, Thrown> {
        if array.is_null() {
            return Err(self.throw("java/lang/NullPointerException", "array is null"));
        }
        let class = self.class_of_static(array);
        if !class.is_array() || class.letter != T::LETTER {
            let text = format!("a {} is not an array of {}", class.name(), T::LETTER as char);
            return Err(self.throw("java/lang/ArrayStoreException", &text));
        }
        let len = self.load_at::<i32>(array, ARRAY_LENGTH, Relaxed) as usize;
        let data = self.at(array.offset() + array_data(T::SHIFT));
        Ok(Elements { data, len, env: self, array, _type: PhantomData })
    }

    /// Copies a whole array.
    pub fn read_array<T: JavaType>(&self, array: Ref) -> Result<Vec<T>, Thrown> {
        Ok(self.elements::<T>(array)?.to_vec())
    }

    /// The elements of a range that Java code named. Throws `ArrayIndexOutOfBoundsException` if it is not in the array.
    pub fn array_range<T: JavaType>(
        &self,
        array: Ref,
        start: i32,
        count: i32,
    ) -> Result<Elements<'_, T>, Thrown> {
        let all = self.elements::<T>(array)?;
        let len = all.len as i64;
        if start < 0 || count < 0 || i64::from(start) + i64::from(count) > len {
            let text = format!("length={len}; regionStart={start}; regionLength={count}");
            return Err(self.throw("java/lang/ArrayIndexOutOfBoundsException", &text));
        }
        let data = all.data.wrapping_add((start as usize) << T::SHIFT);
        Ok(Elements { data, len: count as usize, ..all })
    }
}
