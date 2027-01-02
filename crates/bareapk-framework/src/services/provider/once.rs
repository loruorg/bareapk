//! A provider that a runtime has once, from the first question on.

use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Thrown};
use parking_lot::ReentrantMutex;

pub(super) struct Once<T> {
    made: OnceLock<Arc<T>>,
    /// Two threads can ask at the same time, and a file has one writer.
    making: ReentrantMutex<()>,
}

impl<T> Default for Once<T> {
    fn default() -> Self {
        Self { made: OnceLock::new(), making: ReentrantMutex::default() }
    }
}

impl<T> Once<T> {
    /// Gives the provider, and makes it for the first one who asks.
    pub fn get(&self, env: &Env, make: impl FnOnce() -> Result<Arc<T>, Thrown>) -> Result<Arc<T>, Thrown> {
        if let Some(known) = self.made.get() {
            return Ok(known.clone());
        }
        let _making = env.blocking(|| self.making.lock());
        if let Some(known) = self.made.get() {
            return Ok(known.clone());
        }
        let made = make()?;
        Ok(self.made.get_or_init(|| made).clone())
    }
}
