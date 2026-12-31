//! A build without the compiler for Java code. The interpreter runs everything.

use std::convert::Infallible;
use std::sync::Arc;

use bareapk_vm::{Env, Vm};

/// There is nothing to set.
#[derive(Clone, Debug, Default)]
pub struct Options {}

/// Nobody has made code that somebody must keep.
#[derive(Clone)]
pub(crate) struct Keeper(Infallible);

impl Keeper {
    pub fn is_quiet(&self) -> bool {
        match self.0 {}
    }

    pub fn has_worked(&self) -> bool {
        match self.0 {}
    }

    pub fn has_news(&self, _: &Env) -> bool {
        match self.0 {}
    }

    pub fn notes_of_start(&self, _: &Env) -> String {
        match self.0 {}
    }
}

pub(crate) fn install(_: &Arc<Vm>, _: Options) -> Option<Keeper> {
    None
}

pub(crate) fn noted(_: &Vm) -> [String; 2] {
    Default::default()
}
