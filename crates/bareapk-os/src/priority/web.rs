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
