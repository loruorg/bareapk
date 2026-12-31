//! `ACTION_IMAGE_CAPTURE` and `ACTION_VIDEO_CAPTURE`. There is no camera app here, so a person chooses a picture or a film in
//! place of a new one, and the app gets it as if a camera had made it.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};

use super::{ui, work};
use crate::java;
use crate::services::provider::Uri;

const ACTIONS: [&str; 3] = [
    "android.media.action.IMAGE_CAPTURE",
    "android.media.action.IMAGE_CAPTURE_SECURE",
    "android.media.action.VIDEO_CAPTURE",
];

/// If an app asks for a new picture or film.
pub(super) fn is_one(action: &str) -> bool {
    ACTIONS.contains(&action)
}

/// The type of what a camera would make.
pub(super) fn mime(action: &str) -> &'static str {
    if action.ends_with("VIDEO_CAPTURE") { "video/*" } else { "image/*" }
}

pub(super) fn explain(env: &Env, activity: Ref, action: &str) -> Result<(), Thrown> {
    let what = if mime(action) == "video/*" { "video" } else { "photo" };
    ui::toast(env, activity, &format!("There is no camera app. Choose a {what}."))
}

/// Ends the screen with the file at an address. A film without a place of its own goes back as its address, so this gives
/// false for it.
pub(super) fn answer(
    env: &Env,
    screen: &Arc<Global>,
    action: &str,
    file: &str,
) -> Result<bool, Thrown> {
    let intent = ui::intent(env, screen.get(env))?;
    // `MediaStore.EXTRA_OUTPUT`: where the app wants the file.
    let output = java::string(env, ui::object_extra(env, intent, "output")?)?;
    let (file, screen) = (file.to_owned(), screen.clone());
    if let Some(output) = output {
        let copy = move |env: &Env| {
            let resolver = ui::resolver(env, crate::services::bound::application(env)?)?;
            let types = "(Landroid/net/Uri;)Ljava/io/InputStream;";
            let input: Ref = env.call(resolver, "openInputStream", types, (Uri::object(env, &file)?,))?;
            let types = "(Landroid/net/Uri;)Ljava/io/OutputStream;";
            let to: Ref = env.call(resolver, "openOutputStream", types, (Uri::object(env, &output)?,))?;
            work::copy(env, input, to)
        };
        work::apart(env, copy, move |env, done| match done {
            Ok(()) => {
                ui::finish(env, screen.get(env), env.new_object("android/content/Intent", "()V", ())?)
            }
            Err(reason) => ui::toast(env, screen.get(env), &reason),
        })?;
        return Ok(true);
    }
    if mime(action) == "video/*" {
        return Ok(false);
    }
    // Without a place for the file, the app gets a small picture.
    const SIDE: i32 = 192;
    let load = move |env: &Env| {
        let resolver = ui::resolver(env, crate::services::bound::application(env)?)?;
        let size = env.new_object("android/util/Size", "(II)V", (SIDE, SIDE))?;
        let types =
            "(Landroid/net/Uri;Landroid/util/Size;Landroid/os/CancellationSignal;)Landroid/graphics/Bitmap;";
        let arguments = (Uri::object(env, &file)?, size, Ref::NULL);
        env.call::<Ref>(resolver, "loadThumbnail", types, arguments).map(|picture| env.global(picture))
    };
    work::apart(env, load, move |env, loaded| match loaded {
        Ok(picture) => {
            let data = env.new_object("android/content/Intent", "()V", ())?;
            let types = "(Ljava/lang/String;Landroid/os/Parcelable;)Landroid/content/Intent;";
            env.call::<Ref>(data, "putExtra", types, (env.new_string("data")?, picture.get(env)))?;
            ui::finish(env, screen.get(env), data)
        }
        Err(reason) => ui::toast(env, screen.get(env), &reason),
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_makes_pictures_and_films() {
        assert_eq!(ACTIONS.map(mime), ["image/*", "image/*", "video/*"]);
        assert!(!is_one("android.media.action.STILL_IMAGE_CAMERA"));
    }
}
