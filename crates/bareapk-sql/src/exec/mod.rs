//! Runs plans.

pub(crate) mod core;
pub(crate) mod eval;
pub(crate) mod explain;
pub(crate) mod frame;
pub(crate) mod group;
pub(crate) mod plan;
pub(crate) mod scan;
pub(crate) mod select;
pub(crate) mod sort;
pub(crate) mod window;

use std::sync::atomic::Ordering;

pub(crate) use self::core::{Core, Db};
use crate::error::{Error, Result, code};
use crate::value::Value;
use frame::Frame;

/// A run of a statement.
pub(crate) struct Exec<'a> {
    pub core: &'a mut Core,
    pub params: &'a [Value],
    pub frame: Frame,
    /// How many triggers are around this one.
    pub depth: usize,
    ticks: u32,
}

/// Takes a row. Gives false when no more rows are wanted.
pub(crate) type Sink<'s> = dyn FnMut(&mut Exec<'_>, &mut Vec<Value>) -> Result<bool> + 's;

impl<'a> Exec<'a> {
    pub fn new(core: &'a mut Core, params: &'a [Value], frame: Frame) -> Exec<'a> {
        Exec { core, params, frame, depth: 0, ticks: 0 }
    }

    /// Looks from time to time if somebody wants the statement to end.
    #[inline]
    pub fn tick(&mut self) -> Result<()> {
        self.ticks = self.ticks.wrapping_add(1);
        if self.ticks & 0xff == 0 && self.core.interrupted.load(Ordering::Relaxed) {
            return Err(Error::new(code::INTERRUPT, "interrupted"));
        }
        Ok(())
    }
}
