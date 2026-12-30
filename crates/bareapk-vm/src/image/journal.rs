//! The calls of natives that make objects of the host, such as fonts.
//!
//! Java fields keep the numbers of such objects, and an image has these fields but not the objects. So the maker writes down
//! each call that makes or changes one, and a session does the same calls in the same order before anything else. Because
//! nothing has made objects before, they get the same numbers.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::Ordering::*;

use crate::class::Method;
use crate::class::at::{At, Many};
use crate::{Env, NativeCode, Thrown, Vm};

/// One call as it is in the image.
#[repr(C)]
pub(crate) struct Call {
    method: At<Method>,
    args: Many<u32>,
    /// Two halves of the result, the lower one first.
    result: [u32; 2],
}

/// The calls while an image is made: method, arguments and result.
#[derive(Default)]
pub(crate) struct Journal(Mutex<Vec<(&'static Method, Vec<u32>, u64)>>);

impl Journal {
    /// Writes a call down. A direct buffer has an address of this process, so the image gets null in its place. A native that
    /// needs its contents gives another result then, and that is reported.
    pub fn note(&self, vm: &Vm, method: &'static Method, args: &[u32], result: u64) {
        let is_buffer = |a: u32| vm.heap().is_object(a) && is_direct_buffer(vm, a);
        let args = args.iter().map(|a| if is_buffer(*a) { 0 } else { *a }).collect();
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push((method, args, result));
    }

    /// The results of all calls. Those that are numbers of host objects are right in a session too.
    pub fn results(&self) -> HashSet<u64> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|c| c.2).collect()
    }

    /// The arguments that name objects. The image must have those.
    pub fn objects(&self, vm: &Vm) -> Vec<u32> {
        let calls = self.0.lock().unwrap_or_else(|e| e.into_inner());
        calls.iter().flat_map(|c| &c.1).copied().filter(|a| vm.heap().is_object(*a)).collect()
    }

    /// The calls in the memory of the image.
    pub fn keep(&self, vm: &Vm) -> &'static [Call] {
        let calls = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let one = |(method, args, result): &(&'static Method, Vec<u32>, u64)| Call {
            method: At::of(Some(*method)),
            args: Many::of(vm.keep_slice(args)),
            result: [*result as u32, (*result >> 32) as u32],
        };
        vm.keep_all(calls.iter().map(one).collect())
    }
}

/// True for a buffer whose memory is not in the Java heap.
pub(crate) fn is_direct_buffer(vm: &Vm, object: u32) -> bool {
    let mut class = Some(vm.class_at(object));
    while let Some(c) = class {
        if c.desc() == b"Ljava/nio/MappedByteBuffer;" {
            return true;
        }
        class = c.parent();
    }
    false
}

impl Env {
    /// Does the calls of an image again. The error names a call that had another result, which makes the image useless.
    pub(crate) fn repeat_calls(&self, calls: &'static [Call]) -> Result<(), String> {
        for call in calls {
            let m = call.method.get().ok_or("a call of the start image has no method")?;
            let entry = self.vm().registry().entry_of(m);
            let code = entry.ok_or_else(|| format!("the start image needs {}", m.full_name()))?.code();
            // SAFETY: the maker has checked the types, and these are the arguments that it gave.
            let result = unsafe { code.call(self, m, call.args.get().as_ptr()) };
            if !self.exception.get().is_null() {
                return Err(format!("{} failed: {}", m.full_name(), self.describe_pending()));
            }
            if [result as u32, (result >> 32) as u32] != call.result {
                return Err(format!("{} gave another result than for the start image", m.full_name()));
            }
        }
        Ok(())
    }

    /// Runs the code that the registry has for a native method.
    pub(crate) fn call_registered(&self, m: &Method, args: &[u32]) -> u64 {
        let entry = self.vm().registry().entry_of(m).expect("only natives with a mark come here");
        // SAFETY: the types were checked before the first call, and the arguments are those of this call.
        unsafe { entry.code().call(self, m, args.as_ptr()) }
    }

    /// The same, and writes the call down for the image.
    pub(crate) fn call_noted(&self, m: &Method, args: &[u32]) -> Result<u64, Thrown> {
        // A session gets the same numbers when it does the call again.
        let apart = self.vm().peers.set_apart(false);
        let result = self.call_registered(m, args);
        self.vm().peers.set_apart(apart);
        self.checked(())?;
        if let Some(maker) = &self.vm().maker {
            maker.journal.note(self.vm(), self.keep_method(m), args, result);
        }
        Ok(result)
    }
}

impl Method {
    /// Gives a native method the code that it has while an image is made. In the image it has its own again.
    pub(crate) fn set_code_ahead(
        &self,
        vm: &Vm,
        code: impl Fn(&Env, &Method, &[u32]) -> Result<u64, Thrown> + Send + Sync + 'static,
    ) {
        vm.space().set_native(self.native.load(Relaxed), vm.keep(NativeCode::raw(code)));
    }
}
