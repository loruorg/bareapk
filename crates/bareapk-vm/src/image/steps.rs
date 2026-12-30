//! Work that each session does before its app starts and that has the same result in all of them, such as what the first
//! process of a device does for all others. The maker of a start image does it after the static initializers, and sessions
//! with the image leave it out.
//!
//! A step obeys the same rules as a static initializer. When it asks for something that differs between sessions, the maker
//! starts again without it, and each session does it.

use super::make::Maker;
use crate::class::loader::hash_of;
use crate::{Env, Thrown, Vm};

#[derive(Clone, Copy)]
pub struct Step {
    /// No two steps have the same one.
    pub name: &'static str,
    pub run: fn(&Env) -> Result<(), Thrown>,
}

impl Env {
    /// Does the steps that the start image does not have.
    pub fn run_steps(&self, steps: &[Step]) -> Result<(), Thrown> {
        steps.iter().filter(|s| !self.vm().is_done_ahead(s.name)).try_for_each(|s| (s.run)(self))
    }

    /// The same for the maker of an image. It notes the steps that do not work there.
    pub(super) fn run_steps_ahead(&self, maker: &Maker, steps: &[Step]) {
        for step in steps {
            if maker.begin_step(step) {
                let failed = (step.run)(self).err().map(|t| self.describe(self.catch(t)));
                maker.end_step(failed.as_deref());
            }
        }
    }
}

impl Vm {
    /// True if the start image has what the step does.
    pub fn is_done_ahead(&self, step: &str) -> bool {
        self.steps_ahead.get().is_some_and(|all| all.contains(&hash_of(step.as_bytes())))
    }
}
