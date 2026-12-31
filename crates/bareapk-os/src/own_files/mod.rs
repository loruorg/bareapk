//! The files of a program in a browser. They are in its own memory, so all threads see the same ones. `std::fs` gets here through
//! the file calls of WASI, which the page hands back to the program, see `calls`.
//!
//! What the page has downloaded is in the tree from the start. Its bytes stay with the page until somebody changes the file.

#[cfg(target_os = "wasi")]
mod calls;
mod open;
#[cfg_attr(not(target_os = "wasi"), path = "page_fake.rs")]
mod page;
mod tree;

/// Why a call has failed, with the numbers of WASI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Error {
    BadFile = 8,
    Exists = 20,
    Invalid = 28,
    /// The page could not load the file.
    Io = 29,
    IsFolder = 31,
    TooManyLinks = 32,
    LongName = 37,
    Missing = 44,
    NoSpace = 51,
    NotFolder = 54,
    NotEmpty = 55,
    NotSupported = 58,
    /// The way leads out of the folder that it begins in.
    Outside = 76,
}

/// What a shared mapping needs: the address of a part of an open file, and what keeps it there. None for a file of the page that
/// nobody has changed and nobody wants to change, because a copy is as good.
pub(crate) fn share(number: u32, at: u64, len: usize, writes: bool) -> Result<Option<(usize, Keeper)>> {
    let node = open::files().get(number)?.node.clone();
    Ok(node.share(at, len, writes)?.map(|at| (at, Keeper(node))))
}

/// As long as this lives, the bytes of a mapped file stay at their place.
#[derive(Clone)]
pub(crate) struct Keeper(#[allow(dead_code)] std::sync::Arc<tree::Node>);

pub type Result<T> = std::result::Result<T, Error>;
