//! For processors without machine code for programs. The interpreter runs everything.

use super::vm::Code;
use crate::raster::lanes::Lanes;

/// There is none.
#[derive(Debug)]
pub enum Machine {}

impl Machine {
    pub fn run(&self, _: u16, _: &mut [Lanes], _: &[Lanes]) {
        match *self {}
    }
}

#[derive(Debug, Default)]
pub(super) struct Warm {}

impl Warm {
    pub fn code<'a>(&self, slow: &'a Code, _: usize) -> &'a Code {
        slow
    }
}
