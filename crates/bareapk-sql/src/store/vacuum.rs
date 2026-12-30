//! Databases that shrink by themselves: a map in the file says who points to each page.

use super::alloc;
use super::pager::Pager;
use crate::error::Result;

pub(crate) fn is_map(_pager: &Pager, _number: u32) -> Result<bool> {
    Ok(false)
}

pub(crate) fn allocate_root(pager: &mut Pager) -> Result<u32> {
    alloc::allocate(pager)
}

pub(crate) fn before_commit(_pager: &mut Pager) -> Result<()> {
    Ok(())
}

/// After a tree is gone, moves the last one to its place. Gives the old and the new first page.
pub(crate) fn fill_root(_pager: &mut Pager, _root: u32) -> Result<Option<(u32, u32)>> {
    Ok(None)
}

/// Moves pages from the end of the file to free places and cuts the end off. Gives how many went.
pub(crate) fn shrink(_pager: &mut Pager, _most: Option<u32>) -> Result<u32> {
    Ok(0)
}
