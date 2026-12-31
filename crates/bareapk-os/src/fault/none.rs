//! Hosts without a way back from a fault: a fault ends the session.

use super::{Context, Fault};

pub struct Point {
    pub fault: Option<Fault>,
}

impl Point {
    pub fn new() -> Point {
        Point { fault: None }
    }
}

pub unsafe fn enter(f: extern "C" fn(*mut u8), data: *mut u8, _point: *mut Point) {
    f(data)
}

#[allow(dead_code)]
pub unsafe fn resume_at(_context: &mut Context<'_>, _point: *mut Point) {}
