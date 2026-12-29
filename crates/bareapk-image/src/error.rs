use std::fmt;

/// Why an image could not be made. The message names the file or format and the problem.
#[derive(Debug)]
pub enum Error {
    /// The host could not read or write a file.
    Io { action: &'static str, path: String, source: std::io::Error },
    /// Data breaks the rules of its format.
    Malformed { what: &'static str, detail: String },
    /// The data is well formed, but uses a feature that this crate does not read.
    Unsupported { what: &'static str, detail: String },
    /// A file that the image needs is not in the package.
    Missing { path: String },
    /// The server refused the request.
    Refused { url: String, status: u16 },
    /// The network failed.
    Network { url: String, detail: String },
    /// A finished download has another checksum than Google's list says.
    Checksum { path: String, expected: String, found: String },
    /// The progress callback asked to stop.
    Cancelled,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub(crate) fn malformed(what: &'static str, detail: impl Into<String>) -> Self {
        Self::Malformed { what, detail: detail.into() }
    }

    pub(crate) fn unsupported(what: &'static str, detail: impl Into<String>) -> Self {
        Self::Unsupported { what, detail: detail.into() }
    }

    pub(crate) fn missing(path: impl Into<String>) -> Self {
        Self::Missing { path: path.into() }
    }

    pub(crate) fn io(
        action: &'static str,
        path: impl AsRef<std::path::Path>,
    ) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.as_ref().display().to_string();
        move |source| Self::Io { action, path, source }
    }

    pub(crate) fn is_missing(&self) -> bool {
        matches!(self, Self::Missing { .. })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { action, path, source } => write!(f, "cannot {action} {path}: {source}"),
            Self::Malformed { what, detail } => write!(f, "damaged {what}: {detail}"),
            Self::Unsupported { what, detail } => write!(f, "unsupported {what}: {detail}"),
            Self::Missing { path } => write!(f, "the package has no file {path}"),
            Self::Refused { url, status: 404 } => write!(
                f,
                "Google answered 404 for {url}. It gives this answer to some networks, for example data centers and \
                 some countries. Download the file on another network and pass the local file"
            ),
            Self::Refused { url, status } => write!(f, "the server answered {status} for {url}"),
            Self::Network { url, detail } => write!(f, "cannot download {url}: {detail}"),
            Self::Checksum { path, expected, found } => {
                write!(
                    f,
                    "{path} is damaged: its SHA-1 is {found}, not {expected}. Delete it and download it again"
                )
            }
            Self::Cancelled => write!(f, "stopped by the caller"),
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

impl From<bareapk_apk::Error> for Error {
    fn from(error: bareapk_apk::Error) -> Self {
        match error {
            bareapk_apk::Error::Io { path, source } => Self::Io { action: "read", path, source },
            bareapk_apk::Error::NotFound { name, .. } => Self::Missing { path: name },
            other => Self::Malformed { what: "archive", detail: other.to_string() },
        }
    }
}
