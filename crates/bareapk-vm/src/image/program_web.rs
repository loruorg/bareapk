//! Which program this is, for the key of an image. A program in a browser does not see its own file. Its host gives the
//! program and the image together, and names both in the target of the image.

use std::io;

pub(super) fn identity() -> io::Result<Vec<u8>> {
    Ok(Vec::new())
}
