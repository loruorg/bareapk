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
    /// The app has machine code only for a processor type whose libraries the platform lacks. The failure names the type, and
    /// `bareapk setup --abi` adds the libraries.
    MissingAbi,
    /// The runtime cannot do this yet, or not on this host.
    Unsupported,
    /// The Android platform files are missing, incomplete, or made for an older BareAPK. The message names the command that
    /// makes them.
    SetupNeeded,
    /// The app did not answer in time.
    Timeout,
    /// The value can only change with the next start of the app. The message names it.
    NeedsRestart,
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
    /// The processor type that is missing, with Android's name for it. Only for [`FailureKind::MissingAbi`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abi: Option<String>,
}

impl Failure {
    /// Makes a failure of a kind with a message.
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into(), abi: None }
    }

    /// The failure of an app that needs the libraries for another processor type.
    pub fn missing_abi(abi: impl Into<String>, message: impl Into<String>) -> Self {
        Self { abi: Some(abi.into()), ..Self::new(FailureKind::MissingAbi, message) }
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_type_is_named() {
        let json = |failure: &Failure| serde_json::to_string(failure).unwrap();
        let plain = Failure::new(FailureKind::NotFound, "no app");
        assert_eq!(json(&plain), r#"{"kind":"not_found","message":"no app"}"#);
        let missing = Failure::missing_abi("x86_64", "no libraries");
        assert_eq!(json(&missing), r#"{"kind":"missing_abi","message":"no libraries","abi":"x86_64"}"#);
        for failure in [plain, missing] {
            assert_eq!(serde_json::from_str::<Failure>(&json(&failure)).unwrap(), failure);
        }
    }
}
