use serde::{Deserialize, Serialize};

/// Why a request failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FailureKind {
    /// The request has a value that cannot be used.
    InvalidRequest,
    /// The named thing (activity, node, permission) does not exist.
    NotFound,
    /// The runtime cannot do this yet, or not on this host.
    Unsupported,
    /// The Android platform files are missing, incomplete, or made for an older BareAPK. The message names the command that
    /// makes them.
    SetupNeeded,
    /// The app did not answer in time.
    Timeout,
    /// The session has ended.
    Ended,
    /// The runtime made a mistake.
    Internal,
}

/// A request that failed. The message names the problem and what to do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    /// The kind, for programs.
    pub kind: FailureKind,
    /// The text, for people.
    pub message: String,
}

impl Failure {
    /// Makes a failure of a kind with a message.
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}
