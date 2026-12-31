//! Classes for the quality of service, which decide who runs first, and on which kind of processor core.

use libc::qos_class_t::{self, QOS_CLASS_DEFAULT, QOS_CLASS_UNSPECIFIED, QOS_CLASS_USER_INTERACTIVE};

/// The class that the thread had before.
pub struct Right(qos_class_t);

fn class() -> qos_class_t {
    let (mut class, mut place) = (QOS_CLASS_UNSPECIFIED, 0);
    // SAFETY: the thread is the caller, and both places live as long as the call.
    unsafe { libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut place) };
    class
}

#[cfg(test)]
pub fn now() -> u32 {
    class() as u32
}

fn set(class: qos_class_t) -> bool {
    // SAFETY: the call takes numbers only.
    unsafe { libc::pthread_set_qos_class_self_np(class, 0) == 0 }
}

impl Right {
    pub fn take_at_once() -> Option<Right> {
        Right::take()
    }

    pub fn take() -> Option<Right> {
        let before = class();
        set(QOS_CLASS_USER_INTERACTIVE).then_some(Right(before))
    }
}

impl Drop for Right {
    fn drop(&mut self) {
        // Nobody can ask for no class.
        set(if matches!(self.0, QOS_CLASS_UNSPECIFIED) { QOS_CLASS_DEFAULT } else { self.0 });
    }
}
