//! Files that are added, or in place of others.

use std::path::Path;

use bareapk_control::phone::{Change, File};
use bareapk_control::{Failure, FailureKind, Phone};
use bareapk_os::{Given, GivenFile, Os, Time};
use bareapk_vm::{Env, Thrown};

use super::{Part, build};
use crate::services::content;
use crate::session::session;

pub(super) const FILES: Part = Part { works: &["files"], heard, announce, ..Part::new("files") };

fn refuse(text: String) -> Failure {
    Failure::new(FailureKind::InvalidRequest, text)
}

/// The files of the computer have to be there.
pub(super) fn check(phone: &Phone) -> Result<(), Failure> {
    for (at, file) in phone.files.iter().flatten().enumerate() {
        if let Some(from) = file.file.as_ref().filter(|from| !Path::new(from).is_file()) {
            return Err(refuse(format!(
                "device.files[{at}].file is {from:?}, and there is no such file on this computer."
            )));
        }
    }
    Ok(())
}

fn given(file: &File) -> GivenFile {
    let what = match (&file.text, &file.file) {
        (Some(text), _) => Given::Bytes(text.clone().into_bytes()),
        (None, Some(from)) => Given::Host(from.into()),
        (None, None) => Given::Missing,
    };
    let modified = file.modified_at.map(|time| Time::from_nanos((time as i64).saturating_mul(1_000_000)));
    // The pattern of the schema lets only octal digits in.
    let mode = file.mode.as_ref().and_then(|mode| u32::from_str_radix(mode, 8).ok());
    GivenFile { path: file.path.clone(), what, mode, modified }
}

/// Gives a process the files of its phone: those of the partitions, which follow from its names, and then those of the list. Each
/// process does this.
pub(crate) fn give_files(os: &Os, phone: &Phone, image: &Path) -> Result<(), Failure> {
    let mut all = build::files(os, phone, image);
    all.extend(phone.files.iter().flatten().map(given));
    os.set_given_files(&all).map_err(|(path, error)| {
        refuse(format!("device.files has {path}, and a phone cannot have a file there: {}.", error.message()))
    })
}

fn heard(env: &Env, change: &Change) -> Result<(), Thrown> {
    let session = session(env);
    env.disk(|os| give_files(os, &change.phone, &session.options.image))
        .map_err(|e| env.throw_state(&e.message))
}

/// The gallery and others look at the media list again when it says that it has changed.
fn announce(env: &Env, _: &Change) -> Result<(), Thrown> {
    let uri = env.new_string("content://media/external")?;
    let types = "(Ljava/lang/String;)Landroid/net/Uri;";
    content::changed(env, env.call_static("android/net/Uri", "parse", types, (uri,))?)
}
