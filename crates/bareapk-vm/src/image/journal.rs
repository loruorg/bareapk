//! The calls of natives that make objects of the host, such as fonts.
//!
//! Java fields keep the numbers of such objects, and an image has these fields but not the objects. So the maker writes down
//! each call that makes or changes one, and a session does the same calls in the same order before anything else. It asks for
//! the numbers that the maker got. Calls for objects that were gone when the image was ready are not in it.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::Ordering::*;

use crate::class::Method;
use crate::class::at::{At, Many};
use crate::peers::Peers;
use crate::{Env, NativeCode, Thrown, Vm};

/// One call as it is in the image.
#[repr(C)]
pub(crate) struct Call {
    method: At<Method>,
    args: Many<u32>,
    /// Two halves of the result, the lower one first.
    result: [u32; 2],
}

/// A call while an image is made: method, arguments and result.
type Noted = (&'static Method, Vec<u32>, u64);

#[derive(Default)]
pub(crate) struct Journal(Mutex<Vec<Noted>>);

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

    /// How many calls a session does again.
    pub fn count(&self) -> usize {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Forgets the calls for objects of the host that are gone.
    pub fn forget_dead(&self, peers: &Peers) {
        let mut calls = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let result = |c: &Noted| number_made(c.0, c.2).filter(|n| peers.has_given(*n as i64));
        let made: HashSet<u64> = calls.iter().filter_map(result).collect();
        let alive = peers.alive().into_iter().map(|n| n as u64);
        let mut needed: HashSet<u64> = alive.filter(|n| made.contains(n)).collect();
        // A call is for the object that it makes, or for the first one that it gets.
        let is_for = |call: &Noted, needed: &HashSet<u64>| {
            let first = || long_arguments(call.0, &call.1).into_iter().find(|n| made.contains(n));
            result(call).or_else(first).is_none_or(|n| needed.contains(&n))
        };
        // It needs all others that it gets, and so the calls for those.
        loop {
            let before = needed.len();
            for call in calls.iter().rev() {
                if is_for(call, &needed) {
                    needed.extend(long_arguments(call.0, &call.1).into_iter().filter(|n| made.contains(n)));
                }
            }
            if needed.len() == before {
                break;
            }
        }
        calls.retain(|call| is_for(call, &needed));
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

/// The number that a call gave, if its type says that it can be that of an object of the host.
fn number_made(method: &Method, result: u64) -> Option<u64> {
    (method.shorty().first() == Some(&b'J') && result != 0).then_some(result)
}

/// The arguments of the type `long`.
fn long_arguments(method: &Method, args: &[u32]) -> Vec<u64> {
    let mut at = usize::from(!method.is_static());
    let mut all = Vec::new();
    for letter in method.shorty().iter().skip(1) {
        let is_wide = matches!(letter, b'J' | b'D');
        if let (b'J', Some([low, high])) = (letter, args.get(at..at + 2)) {
            all.push(u64::from(*high) << 32 | u64::from(*low));
        }
        at += 1 + usize::from(is_wide);
    }
    all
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
        let vm = self.vm();
        vm.repeats_calls.store(true, Relaxed);
        let result = calls.iter().try_for_each(|call| self.repeat_call(call));
        vm.repeats_calls.store(false, Relaxed);
        vm.peers.want(None);
        result
    }

    fn repeat_call(&self, call: &Call) -> Result<(), String> {
        let m = call.method.get().ok_or("a call of the start image has no method")?;
        let entry = self.vm().registry().entry_of(m);
        let code = entry.ok_or_else(|| format!("the start image needs {}", m.full_name()))?.code();
        let wanted = number_made(m, u64::from(call.result[1]) << 32 | u64::from(call.result[0]));
        self.vm().peers.want(wanted.map(|n| n as i64));
        // SAFETY: the maker has checked the types, and these are the arguments that it gave.
        let result = unsafe { code.call(self, m, call.args.get().as_ptr()) };
        if !self.exception.get().is_null() {
            return Err(format!("{} failed: {}", m.full_name(), self.describe_pending()));
        }
        if [result as u32, (result >> 32) as u32] != call.result {
            return Err(format!("{} gave another result than for the start image", m.full_name()));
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
