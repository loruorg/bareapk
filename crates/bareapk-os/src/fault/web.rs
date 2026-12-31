//! Memory faults in a browser: there are none that a program can see. An access behind the end of the memory ends the program,
//! and everything in front of the end can be read and written.

use std::marker::PhantomData;

/// The registers of a thread at a fault. No value of this exists here.
pub struct Context<'a>(PhantomData<&'a mut ()>);

pub fn install() {}

pub fn prepare_thread() {}
