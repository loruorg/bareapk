//! Machine code that wants to hear of each other rate of the screen.

use std::sync::{Arc, Weak};

use bareapk_native::Argument;
use bareapk_vm::Vm;
use parking_lot::Mutex;

use crate::code::GuestCall;
use crate::natives::os::looper::Looper;

/// A function of the app, and what it wants to get with each call.
type Callback = (u64, u64);

struct Listener {
    looper: Weak<Looper>,
    callback: Callback,
    /// Nanoseconds between two pictures, as it was told last.
    period: u64,
}

#[derive(Default)]
struct Listeners(Mutex<Vec<Listener>>);

fn period(vm: &Vm) -> u64 {
    let rate = crate::session::of(vm).map_or(60.0, |s| s.device.rate());
    (1e9 / f64::from(rate)) as u64
}

fn tell(looper: &Looper, (function, data): Callback, period: u64) {
    let arguments = vec![Argument::Long(period), data.into()];
    looper.post_call(GuestCall { function, arguments, after: None });
}

pub(super) fn listen(vm: &Vm, looper: Arc<Looper>, callback: Callback) {
    let period = period(vm);
    let listener = Listener { looper: Arc::downgrade(&looper), callback, period };
    vm.extension::<Listeners>().0.lock().push(listener);
    tell(&looper, callback, period);
}

pub(super) fn forget(vm: &Vm, callback: Callback) {
    vm.extension::<Listeners>().0.lock().retain(|l| l.callback != callback);
}

/// Tells those who have heard of another rate before.
pub(crate) fn changed(vm: &Vm) {
    let (all, now) = (vm.extension::<Listeners>(), period(vm));
    let mut all = all.0.lock();
    all.retain(|l| l.looper.strong_count() > 0);
    for listener in all.iter_mut().filter(|l| l.period != now) {
        listener.period = now;
        if let Some(looper) = listener.looper.upgrade() {
            tell(&looper, listener.callback, now);
        }
    }
}
