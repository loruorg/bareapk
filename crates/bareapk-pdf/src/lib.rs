//! PDF files for BareAPK: [`write`] makes a file from recorded drawing calls, and [`PdfFile`] draws the pages of a file
//! into bitmaps.

mod read;
mod shapes;
mod write;

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

pub use read::PdfFile;
pub use write::{Page, write};

/// Why a file cannot be read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfError {
    /// The bytes are no PDF file, or the file is broken.
    Broken,
    /// The file opens only with a password.
    Locked,
    /// The file has no page with this number.
    NoPage,
    /// The pages cannot be written, for example with a size of zero.
    CannotWrite,
}

impl fmt::Display for PdfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PdfError::Broken => "file not in PDF format or corrupted",
            PdfError::Locked => "password required or incorrect password",
            PdfError::NoPage => "the file has no page with this number",
            PdfError::CannotWrite => "the pages cannot be written as a PDF file",
        })
    }
}

impl std::error::Error for PdfError {}

/// Files come from anywhere. A fault in the parser must end the file, not the app.
fn guarded<T>(error: PdfError, run: impl FnOnce() -> Result<T, PdfError>) -> Result<T, PdfError> {
    catch_unwind(AssertUnwindSafe(run)).unwrap_or(Err(error))
}
