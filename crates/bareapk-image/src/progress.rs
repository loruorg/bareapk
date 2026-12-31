/// What a long operation is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event<'a> {
    /// Bytes of the package that are on the disk, of all its bytes.
    Download { done: u64, total: u64 },
    /// The network does not work now. The download goes on where it was after this time.
    Interrupted { seconds: u64 },
    /// Bytes whose checksum was compared, of all bytes.
    Verify { done: u64, total: u64 },
    /// The build reads this partition or module, the `done`th of `total`.
    Read { name: &'a str, done: usize, total: usize },
    /// The folder is complete.
    Finished { files: usize, bytes: u64 },
}

/// Receives events. Return `false` to stop the operation with [`Error::Cancelled`](crate::Error::Cancelled).
pub type Progress<'a> = &'a mut dyn FnMut(Event) -> bool;

pub(crate) fn report(progress: &mut dyn FnMut(Event) -> bool, event: Event) -> crate::Result<()> {
    if progress(event) { Ok(()) } else { Err(crate::Error::Cancelled) }
}
