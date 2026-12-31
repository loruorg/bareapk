//! The parts of instructions that are rare, long or can throw.

use std::sync::atomic::Ordering::{self, *};

use bareapk_dex::{Insn, Payload};

use super::call::pretty;
use crate::api::{order, store_order};
use crate::class::dexfile::DexFile;
use crate::class::resolve::Call;
use crate::class::{Class, Field, Method, dotted, source_name};
use crate::object::{ARRAY_LENGTH, JavaType, Ref, array_data, shift_of};
use crate::{Env, Thrown};

pub(super) fn file_of(class: &'static Class) -> &'static DexFile {
    class.file().expect("bytecode comes from a DEX file")
}

fn field_text(f: &Field) -> String {
    format!("{} {}.{}", source_name(f.descriptor()), f.class().name(), f.name())
}

impl Env {
    /// The method that runs now, and the position of its instruction.
    fn current(&self) -> (&'static Method, u32) {
        self.frames().next().expect("the callers run inside of an activation")
    }

    pub(crate) fn current_class(&self) -> &'static Class {
        self.current().0.class_static()
    }

    pub(crate) fn load_raw(&self, o: Ref, at: u32, letter: u8, order: Ordering) -> u64 {
        self.load_value(o, at, letter, order).to_raw()
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn get_field(&self, index: u32, object: u32) -> Result<u64, Thrown> {
        let f = self.resolve_field(self.current_class(), index, false, false)?;
        if object == 0 {
            let text = format!(
                "Attempt to read from field '{}' on a null object reference in method '{}'",
                field_text(f),
                pretty(self.current().0)
            );
            return Err(self.throw_null(&text));
        }
        Ok(self.load_raw(Ref::from_offset(object), f.offset, f.letter(), order(f)))
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn put_field(&self, index: u32, object: u32, raw: u64) -> Result<(), Thrown> {
        let f = self.resolve_field(self.current_class(), index, false, true)?;
        if object == 0 {
            let text = format!(
                "Attempt to write to field '{}' on a null object reference in method '{}'",
                field_text(f),
                pretty(self.current().0)
            );
            return Err(self.throw_null(&text));
        }
        let value = crate::Value::from_raw(f.letter(), raw);
        self.store_value(Ref::from_offset(object), f.offset, value, store_order(f));
        Ok(())
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn get_static(&self, index: u32) -> Result<u64, Thrown> {
        let f = self.resolve_field(self.current_class(), index, true, false)?;
        Ok(self.load_raw(f.class_static().object(), f.offset, f.letter(), order(f)))
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn put_static(&self, index: u32, raw: u64) -> Result<(), Thrown> {
        let f = self.resolve_field(self.current_class(), index, true, true)?;
        let value = crate::Value::from_raw(f.letter(), raw);
        self.store_value(f.class_static().object(), f.offset, value, store_order(f));
        Ok(())
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn new_instance(&self, index: u32) -> Result<u32, Thrown> {
        let class = self.resolve_type(self.current_class(), index)?;
        self.initialize(class)?;
        self.alloc_initialized(class).map(Ref::offset)
    }

    #[inline(never)]
    pub(crate) fn new_array_of(&self, index: u32, len: i32) -> Result<u32, Thrown> {
        let class = self.resolve_type(self.current_class(), index)?;
        self.alloc_array(class, len).map(Ref::offset)
    }

    /// The words that the registers of an instruction have, in the order of its operands.
    fn words(insn: &Insn, regs: *const u32) -> Vec<u32> {
        // SAFETY: the code was checked, so each operand is a register of the frame.
        insn.args().map(|r| unsafe { *regs.add(r.into()) }).collect()
    }

    /// `filled-new-array`.
    #[inline(never)]
    pub(super) fn filled_array(&self, regs: *const u32) -> Result<u32, Thrown> {
        let insn = self.current_insn()?;
        self.filled_array_of(insn.index, &Self::words(&insn, regs))
    }

    pub(crate) fn filled_array_of(&self, index: u32, words: &[u32]) -> Result<u32, Thrown> {
        let class = self.resolve_type(self.current_class(), index)?;
        if !class.is_array() || matches!(class.letter, b'J' | b'D') {
            let text = format!("filled-new-array of {}", class.name());
            return Err(self.throw("java/lang/VerifyError", &text));
        }
        let array = self.alloc_array(class, words.len() as i32)?;
        for (i, raw) in words.iter().enumerate() {
            let value = crate::Value::from_raw(class.letter, (*raw).into());
            self.store_value(
                array,
                array_data(shift_of(class.letter)) + ((i as u32) << shift_of(class.letter)),
                value,
                Relaxed,
            );
        }
        Ok(array.offset())
    }

    pub(crate) fn current_insn(&self) -> Result<Insn, Thrown> {
        let (method, pc) = self.current();
        let code = method.code().map(|c| c.insns).unwrap_or(&[]);
        Insn::decode(code, pc as usize).map_err(|e| self.throw("java/lang/VerifyError", &e.to_string()))
    }

    #[inline(never)]
    pub(crate) fn fill_array(&self, array: u32) -> Result<(), Thrown> {
        let insn = self.current_insn()?;
        let (method, pc) = self.current();
        let code = method.code().map(|c| c.insns).unwrap_or(&[]);
        let at = pc.wrapping_add_signed(insn.offset) as usize;
        let Ok(Payload::ArrayData { width, count, data }) = Payload::decode(code, at) else {
            return Err(self.throw("java/lang/VerifyError", "bad array data"));
        };
        if array == 0 {
            return Err(self.throw_null("null array in FILL_ARRAY_DATA"));
        }
        let array = Ref::from_offset(array);
        let class = self.class_of_static(array);
        let len = self.load_at::<i32>(array, ARRAY_LENGTH, Relaxed);
        let shift = shift_of(class.letter);
        if !class.is_array() || class.letter == b'L' || 1 << shift != width {
            return Err(self.throw("java/lang/VerifyError", "array data of another type"));
        }
        if count > len as u32 {
            let text = format!("failed FILL_ARRAY_DATA; length={len}, index={}", count - 1);
            return Err(self.throw("java/lang/ArrayIndexOutOfBoundsException", &text));
        }
        let to = self.at(array.offset() + array_data(shift));
        // SAFETY: the array has room for `count` elements of `width` bytes, and so has the data.
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), to, count as usize * usize::from(width))
        };
        Ok(())
    }

    #[inline(never)]
    pub(crate) fn check_cast(&self, index: u32, object: u32) -> Result<(), Thrown> {
        let class = self.resolve_type(self.current_class(), index)?;
        let is = self.class_of_static(Ref::from_offset(object));
        if is.is_subclass_of(class) {
            return Ok(());
        }
        Err(self.throw_cast(is, class))
    }

    #[cold]
    pub(crate) fn throw_cast(&self, is: &Class, wanted: &Class) -> Thrown {
        let text = format!("{} cannot be cast to {}", dotted(is.descriptor()), dotted(wanted.descriptor()));
        self.throw("java/lang/ClassCastException", &text)
    }

    #[inline(never)]
    pub(crate) fn instance_of(&self, index: u32, object: u32) -> Result<bool, Thrown> {
        let class = self.resolve_type(self.current_class(), index)?;
        Ok(self.class_of_static(Ref::from_offset(object)).is_subclass_of(class))
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn throw_store(&self, value: u32, array: u32) -> Thrown {
        let is = self.class_of_static(Ref::from_offset(value));
        let to = self.class_of_static(Ref::from_offset(array));
        let text = format!(
            "{} cannot be stored in an array of type {}",
            source_name(is.descriptor()),
            source_name(to.descriptor())
        );
        self.throw("java/lang/ArrayStoreException", &text)
    }

    /// An array access that failed: the array is null, or the index is outside.
    #[cold]
    #[inline(never)]
    pub(crate) fn throw_element(&self, array: u32, index: u32, write: bool) -> Thrown {
        if array == 0 {
            let how = if write { "write to" } else { "read from" };
            return self.throw_null(&format!("Attempt to {how} null array"));
        }
        let len = self.load_at::<i32>(Ref::from_offset(array), ARRAY_LENGTH, Relaxed);
        let text = format!("length={len}; index={}", index as i32);
        self.throw("java/lang/ArrayIndexOutOfBoundsException", &text)
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn throw_null_lock(&self) -> Thrown {
        self.throw_null("Attempt to do a synchronize operation on a null object")
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn throw_division(&self) -> Thrown {
        self.throw("java/lang/ArithmeticException", "divide by zero")
    }

    #[cold]
    #[inline(never)]
    pub(crate) fn throw_value(&self, object: u32) -> Thrown {
        if object == 0 {
            return self.throw_null("Attempt to throw a null exception");
        }
        self.throw_object(Ref::from_offset(object))
    }

    /// The method of a call whose object is null.
    #[cold]
    #[inline(never)]
    pub(crate) fn throw_null_call(&self, index: u32, call: Call) -> Thrown {
        match self.resolve_method(self.current_class(), index, call) {
            Ok(m) => {
                let kind = format!("{call:?}").to_lowercase();
                let text =
                    format!("Attempt to invoke {kind} method '{}' on a null object reference", pretty(m));
                self.throw_null(&text)
            }
            Err(t) => t,
        }
    }

    /// The code for a call through an interface, with a memory of earlier answers.
    #[inline(always)]
    pub(crate) fn find_interface(
        &self,
        class: &'static Class,
        m: &'static Method,
    ) -> Result<&'static Method, Thrown> {
        let key = u64::from(class.id) << 32 | u64::from(m.id);
        let slot = &self.call_cache[((class.id >> 3 ^ m.id >> 4) as usize) % crate::env::CALL_CACHE];
        let (known, target) = slot.get();
        if known == key {
            // SAFETY: only methods of the runtime are stored, and they live as long as it.
            return Ok(unsafe { &*target });
        }
        self.find_interface_slow(class, m, key)
    }

    #[inline(never)]
    fn find_interface_slow(
        &self,
        class: &'static Class,
        m: &'static Method,
        key: u64,
    ) -> Result<&'static Method, Thrown> {
        let target = if m.class().is_interface() {
            if !m.is_virtual() {
                m
            } else {
                match class.select_interface(m.class(), m.vindex.load(Relaxed)) {
                    Some(t) => t,
                    None => {
                        let text = format!(
                            "Class '{}' does not implement interface '{}' in call to '{}'",
                            class.name(),
                            m.class().name(),
                            pretty(m)
                        );
                        return Err(self.throw("java/lang/IncompatibleClassChangeError", &text));
                    }
                }
            }
        } else {
            class.select(m)
        };
        let slot = &self.call_cache[((class.id >> 3 ^ m.id >> 4) as usize) % crate::env::CALL_CACHE];
        slot.set((key, target));
        Ok(target)
    }

    /// `new String(...)`: a factory makes the string, and each register that had the empty one gets it.
    #[inline(never)]
    pub(super) fn init_string(&self, init: &'static Method, regs: *mut u32) -> Result<(), Thrown> {
        let words = Self::words(&self.current_insn()?, regs);
        let made = self.make_string(init, &words)?;
        for i in 0..usize::from(self.current().0.registers.load(Relaxed)) {
            // SAFETY: the index is below the number of registers of the frame.
            unsafe {
                if *regs.add(i) == words[0] {
                    *regs.add(i) = made;
                }
            }
        }
        Ok(())
    }

    /// Makes the string that a constructor stands for. The first word is the object that the constructor was called with.
    pub(crate) fn make_string(&self, init: &'static Method, words: &[u32]) -> Result<u32, Thrown> {
        let factory = self.string_factory(init)?;
        let Some((old, args)) = words.split_first().filter(|w| w.1.len() == usize::from(factory.ins)) else {
            return Err(self.throw("java/lang/VerifyError", "wrong number of arguments"));
        };
        if *old == 0 {
            return Err(self.throw_null("constructor of a null string"));
        }
        self.invoke_raw(factory, args).map(|raw| raw as u32)
    }

    /// `const-method-handle`, `const-method-type` and calls whose target is made at run time.
    #[inline(never)]
    pub(super) fn dynamic(&self, regs: *const u32) -> Result<u64, Thrown> {
        let insn = self.current_insn()?;
        self.dynamic_of(&insn, &Self::words(&insn, regs))
    }

    pub(crate) fn dynamic_of(&self, insn: &Insn, args: &[u32]) -> Result<u64, Thrown> {
        let from = self.current_class();
        // It boxes values, and makes lists of them.
        let _scope = self.fresh.begin(true);
        match insn.code {
            0xfa | 0xfb => self.invoke_polymorphic(from, insn.index, insn.proto, args),
            0xfc | 0xfd => self.invoke_custom(from, insn.index, args),
            0xfe => self.resolve_method_handle(from, insn.index).map(|r| r.to_raw()),
            _ => self.resolve_method_type(from, insn.index).map(|r| r.to_raw()),
        }
    }
}
