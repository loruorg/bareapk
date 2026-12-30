//! `glGen...`, `glDelete...` and `glIs...` for objects that are alike in this.

use super::names::Names;
use super::{Context, positive};
use crate::api::{Args, Gl};

impl Context {
    /// `glGenX(count, names)`
    pub(crate) fn generate<T>(a: &Args<'_>, names: &mut Names<T>) -> Gl<u64> {
        let count = positive(a.i(0))? as usize;
        // The memory is checked before numbers are taken.
        let mut list = vec![0u32; count.min(1 << 20)];
        a.put(1, &list)?;
        list.iter_mut().for_each(|n| *n = names.take());
        a.put(1, &list)?;
        Ok(0)
    }

    /// The names of `glDeleteX(count, names)`, without zeros.
    pub(crate) fn deleted(a: &Args<'_>) -> Gl<Vec<u32>> {
        let count = positive(a.i(0))? as usize;
        Ok(a.list::<u32>(1, count)?.iter().copied().filter(|n| *n != 0).collect())
    }
}
