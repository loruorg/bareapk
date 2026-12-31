//! A build without the feature `heif`: such pictures give an error that says so.

use super::Frame;

const MISSING: &str =
    "this build cannot read HEIF and AVIF pictures, because it is without the feature `heif`";

pub fn hevc(_: &[u8], _: &[u8]) -> Result<Frame, String> {
    Err(MISSING.into())
}

pub fn av1(_: &[u8], _: &[u8]) -> Result<Frame, String> {
    Err(MISSING.into())
}
