//! Takes and gives back pages. Free ones are in a list in the file.

use super::pager::{Note, Pager, header};
use super::{put_u32, u32_at, vacuum};
use crate::error::{Error, Result};

/// A page with zeros that nobody uses.
pub(crate) fn allocate(pager: &mut Pager) -> Result<u32> {
    let head = pager.page(1)?;
    let (trunk, free) = (u32_at(&head, header::FREE_LIST), u32_at(&head, header::FREE_COUNT));
    if free == 0 || trunk == 0 {
        return add(pager);
    }
    let page = pager.page(trunk)?;
    let leaves = u32_at(&page, 4) as usize;
    if leaves > pager.usable / 4 - 2 {
        return Err(Error::corrupt());
    }
    let number = if leaves == 0 {
        let next = u32_at(&page, 0);
        put_u32(pager.page_mut(1)?, header::FREE_LIST, next);
        trunk
    } else {
        put_u32(pager.page_mut(trunk)?, 4, leaves as u32 - 1);
        u32_at(&page, 4 + leaves * 4)
    };
    drop(page);
    if number < 2 || number > pager.count() {
        return Err(Error::corrupt());
    }
    put_u32(pager.page_mut(1)?, header::FREE_COUNT, free - 1);
    pager.page_mut(number)?.fill(0);
    pager.note(number, Note::TAKEN);
    Ok(number)
}

/// The pages of the list, first those that hold it.
pub(crate) fn free_pages(pager: &mut Pager) -> Result<Vec<u32>> {
    let head = pager.page(1)?;
    let (mut trunk, count) = (u32_at(&head, header::FREE_LIST), u32_at(&head, header::FREE_COUNT) as usize);
    let mut out = Vec::with_capacity(count.min(1 << 20));
    while trunk != 0 && out.len() < count {
        let page = pager.page(trunk)?;
        let leaves = (u32_at(&page, 4) as usize).min(pager.usable / 4 - 2);
        out.push(trunk);
        out.extend((0..leaves).map(|i| u32_at(&page, 8 + i * 4)));
        trunk = u32_at(&page, 0);
    }
    if out.len() == count { Ok(out) } else { Err(Error::corrupt()) }
}

/// Writes the whole list again.
pub(crate) fn write_free_list(pager: &mut Pager, pages: &std::collections::BTreeSet<u32>) -> Result<()> {
    let head = pager.page_mut(1)?;
    put_u32(head, header::FREE_LIST, 0);
    put_u32(head, header::FREE_COUNT, 0);
    pages.iter().try_for_each(|page| free(pager, *page))
}

/// Takes a certain page from the list. Gives false if it is not free.
pub(crate) fn take(pager: &mut Pager, number: u32) -> Result<bool> {
    let mut pages: std::collections::BTreeSet<u32> = free_pages(pager)?.into_iter().collect();
    let found = pages.remove(&number);
    if found {
        write_free_list(pager, &pages)?;
    }
    Ok(found)
}

/// Makes the file longer by a page.
pub(crate) fn add(pager: &mut Pager) -> Result<u32> {
    loop {
        let number = pager.count() + 1;
        pager.extend(number)?;
        if number != pager.lock_page() && !vacuum::is_map(pager, number) {
            return Ok(number);
        }
    }
}

/// Gives a page back.
pub(crate) fn free(pager: &mut Pager, number: u32) -> Result<()> {
    if number < 2 || number > pager.count() {
        return Err(Error::corrupt());
    }
    let head = pager.page(1)?;
    let (trunk, count) = (u32_at(&head, header::FREE_LIST), u32_at(&head, header::FREE_COUNT));
    drop(head);
    // Old versions of SQLite cannot read a list page that is full to its end.
    let most = pager.usable / 4 - 8;
    let leaves = if count > 0 && trunk > 0 { u32_at(&pager.page(trunk)?, 4) as usize } else { most };
    if leaves < most {
        let page = pager.page_mut(trunk)?;
        put_u32(page, 8 + leaves * 4, number);
        put_u32(page, 4, leaves as u32 + 1);
    } else {
        let page = pager.page_mut(number)?;
        page.fill(0);
        put_u32(page, 0, trunk);
        put_u32(pager.page_mut(1)?, header::FREE_LIST, number);
    }
    pager.note(number, Note::FREE);
    put_u32(pager.page_mut(1)?, header::FREE_COUNT, count + 1);
    Ok(())
}
