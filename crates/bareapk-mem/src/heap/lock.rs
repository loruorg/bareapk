//! A lock that never allocates, because the allocator uses it.

pub struct Lock(Inner);

#[cfg(not(target_vendor = "apple"))]
type Inner = std::sync::Mutex<()>;
#[cfg(target_vendor = "apple")]
type Inner = std::cell::UnsafeCell<libc::os_unfair_lock_s>;

// SAFETY: the system made this lock for use by several threads.
#[cfg(target_vendor = "apple")]
unsafe impl Sync for Lock {}

#[cfg(not(target_vendor = "apple"))]
pub struct Guard<'a>(#[allow(dead_code)] std::sync::MutexGuard<'a, ()>);
#[cfg(target_vendor = "apple")]
pub struct Guard<'a>(&'a Lock);

impl Lock {
    pub const fn new() -> Lock {
        #[cfg(not(target_vendor = "apple"))]
        return Lock(std::sync::Mutex::new(()));
        #[cfg(target_vendor = "apple")]
        Lock(std::cell::UnsafeCell::new(libc::OS_UNFAIR_LOCK_INIT))
    }

    #[inline]
    pub fn lock(&self) -> Guard<'_> {
        #[cfg(not(target_vendor = "apple"))]
        return Guard(self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        #[cfg(target_vendor = "apple")]
        {
            // SAFETY: the lock lives as long as the reference, and the guard unlocks it on this thread.
            unsafe { libc::os_unfair_lock_lock(self.0.get()) };
            Guard(self)
        }
    }
}

#[cfg(target_vendor = "apple")]
impl Drop for Guard<'_> {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: this thread has locked it.
        unsafe { libc::os_unfair_lock_unlock(self.0.0.get()) };
    }
}
