//! All threads of a page have the same right, and nobody can ask for more.

pub enum Right {}

impl Right {
    pub fn take() -> Option<Right> {
        None
    }

    pub fn take_at_once() -> Option<Right> {
        None
    }
}

impl Drop for Right {
    /// Whoever has a right on another system gives it back at a certain place, and that code is the same here.
    fn drop(&mut self) {
        match *self {}
    }
}
