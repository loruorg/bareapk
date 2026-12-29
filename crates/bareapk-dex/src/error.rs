use std::fmt;

/// A damaged or unsupported DEX file. It names the part and the place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The file does not start like a DEX file.
    NotDex,
    /// The version is not one of 035 to 041.
    Version([u8; 3]),
    /// The file is written for a processor with the other byte order.
    ByteOrder,
    /// The memory of the file does not start at a multiple of four.
    Alignment,
    /// A part reaches past the end of the file.
    Truncated { what: &'static str, offset: usize },
    /// An index is not in its table.
    Index { what: &'static str, index: u32, size: u32 },
    /// A value that the format does not allow.
    Invalid { what: &'static str, offset: usize },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotDex => write!(f, "this is not a DEX file"),
            Error::Version(v) => {
                write!(f, "DEX version `{}` is not supported (035 to 041 are)", v.escape_ascii())
            }
            Error::ByteOrder => {
                write!(f, "the DEX file has big-endian byte order, which Android does not use")
            }
            Error::Alignment => write!(f, "the DEX data is not aligned to four bytes in memory"),
            Error::Truncated { what, offset } => {
                write!(f, "the DEX file ends inside of: {what} (offset {offset:#x})")
            }
            Error::Index { what, index, size } => {
                write!(f, "{what} index {index} is out of range, the DEX file has {size}")
            }
            Error::Invalid { what, offset } => write!(f, "damaged DEX file: {what} (offset {offset:#x})"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
