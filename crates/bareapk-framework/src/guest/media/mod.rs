//! `libmediandk`: codecs, files and formats for machine code, over the same parts as the Java classes.

mod codec;
mod extractor;
mod format;
mod images;
mod muxer;
mod source;

use super::{Answer, Guest, Library, text};

pub(super) use codec::Coding;
pub(super) use extractor::Reading;
pub(super) use format::Shared as SharedFormat;
pub(super) use images::{Reader as ImageReader, Taken};
pub(super) use muxer::Writing;
pub(super) use source::Custom;

/// `media_status_t`.
const OK: i32 = 0;
const UNKNOWN: i32 = -10_000;
const MALFORMED: i32 = -10_001;
const UNSUPPORTED: i32 = -10_002;
const INVALID_OBJECT: i32 = -10_003;
const INVALID_PARAMETER: i32 = -10_004;
const INVALID_OPERATION: i32 = -10_005;
const IO: i32 = -10_007;

fn status(done: bool) -> i32 {
    if done { OK } else { UNKNOWN }
}

pub(super) fn register(library: Library) -> Library {
    let library = codec::register(library);
    let library = extractor::register(library);
    let library = format::register(library);
    let library = images::register(library);
    let library = muxer::register(library);
    let library = source::register(library);
    // There is no protected content. Apps ask before they use it.
    library.functions(&[
        ("AMediaCrypto_isCryptoSchemeSupported", |_, _| Ok(0)),
        ("AMediaDrm_isCryptoSchemeSupported", |_, _| Ok(0)),
        ("AMediaDrm_createByUUID", |_, _| Ok(0)),
        ("AMediaCrypto_new", |_, _| Ok(0)),
    ])
}
