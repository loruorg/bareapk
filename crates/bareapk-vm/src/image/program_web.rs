//! Which program this is, for the key of an image. A program in a browser does not see its own file, so the host says it.

use std::io;

/// The variable with a digest of the program. The host gives the same to the program that makes the image and to its sessions.
const PROGRAM: &str = "BAREAPK_PROGRAM";

pub(super) fn identity() -> io::Result<Vec<u8>> {
    match std::env::var(PROGRAM) {
        Ok(digest) if !digest.is_empty() => Ok(digest.into_bytes()),
        _ => Err(io::Error::other(format!("the host does not give {PROGRAM}, the digest of the program"))),
    }
}
