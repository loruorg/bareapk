//! Which program this is, for the key of an image.

use std::io;

/// Its length and date, because a digest of it would take longer than a start.
pub(super) fn identity() -> io::Result<Vec<u8>> {
    let program = std::fs::metadata(std::env::current_exe()?)?;
    let changed = program.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    Ok([&program.len().to_le_bytes()[..], &changed.as_nanos().to_le_bytes()].concat())
}
