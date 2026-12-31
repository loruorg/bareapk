use std::fmt;

/// Why a file could not be read. The message names the part of the file and the problem.
#[derive(Debug)]
pub enum Error {
    /// The operating system refused to open or read a file.
    Io { path: String, source: std::io::Error },
    /// The data breaks the rules of its format.
    Malformed { what: &'static str, detail: String },
    /// The archive, table or manifest has no such item.
    NotFound { what: &'static str, name: String },
    /// The data is well formed, but uses something that this crate does not read.
    Unsupported { what: &'static str, detail: String },
    /// The app comes in several APKs, and not all that it needs are there.
    MissingSplit { package: String },
    /// A signature or digest does not match the contents.
    Signature { scheme: &'static str, detail: String },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn malformed(what: &'static str, detail: impl Into<String>) -> Self {
        Self::Malformed { what, detail: detail.into() }
    }

    pub fn not_found(what: &'static str, name: impl Into<String>) -> Self {
        Self::NotFound { what, name: name.into() }
    }

    pub fn unsupported(what: &'static str, detail: impl Into<String>) -> Self {
        Self::Unsupported { what, detail: detail.into() }
    }

    pub fn signature(scheme: &'static str, detail: impl Into<String>) -> Self {
        Self::Signature { scheme, detail: detail.into() }
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound { .. })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(f, "cannot read {path}: {source}"),
            Self::Malformed { what, detail } => write!(f, "damaged {what}: {detail}"),
            Self::NotFound { what, name } => write!(f, "no {what} named {name}"),
            Self::Unsupported { what, detail } => write!(f, "unsupported {what}: {detail}"),
            Self::MissingSplit { package } => write!(
                f,
                "{package} is split into several APKs, and some of them are missing. Open all of them together, or the archive \
                 that has them (.apks, .xapk or .apkm)"
            ),
            Self::Signature { scheme, detail } => write!(f, "signature {scheme}: {detail}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
