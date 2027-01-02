//! Classes that ask for the films and files that a camera can make.

use bareapk_vm::{Env, Ref, Registry, Thrown};

use crate::camera::{lenses, of_phone::PRIVATE};
use crate::java;
use crate::raw::nothing;
use crate::session::session;

/// What a film has in common with all others: seconds, the kind of the file (MP4), the encoders (H.264 and AAC), pictures in a second,
/// and the sound.
const SECONDS: i32 = 30;
const MP4: i32 = 2;
const H264: i32 = 2;
const AAC: i32 = 3;
const RATE: i32 = 30;
const SOUND_BITS: i32 = 192_000;
const SOUND_RATE: i32 = 48_000;
const CHANNELS: i32 = 2;

/// A film of one quality: its number in `CamcorderProfile`, its size and bits in a second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Quality {
    number: i32,
    size: (i32, i32),
    bits: i32,
}

const fn quality(number: i32, width: i32, height: i32, bits: i32) -> Quality {
    Quality { number, size: (width, height), bits }
}

/// The smallest first. Our encoder is not made for more pixels.
const ALL: [Quality; 7] = [
    quality(2, 176, 144, 192_000),
    quality(7, 320, 240, 512_000),
    quality(3, 352, 288, 800_000),
    quality(9, 640, 480, 3_000_000),
    quality(4, 720, 480, 5_000_000),
    quality(5, 1280, 720, 12_000_000),
    quality(6, 1920, 1080, 17_000_000),
];

/// `QUALITY_TIME_LAPSE_LOW` and what comes behind: the same qualities, for films that run faster. The numbers from
/// `QUALITY_HIGH_SPEED_LOW` on are for cameras that take more pictures than ours.
const LAPSE: i32 = 1000;
const FAST: i32 = 2000;

/// The film of a quality for a camera that has these sizes.
fn film(sizes: &[(i32, i32)], number: i32) -> Option<Quality> {
    let number = if (LAPSE..FAST).contains(&number) { number - LAPSE } else { number };
    let mut all = ALL.into_iter().filter(|quality| sizes.contains(&quality.size));
    match number {
        // `QUALITY_LOW` and `QUALITY_HIGH`.
        0 => all.next(),
        1 => all.next_back(),
        number => all.find(|quality| quality.number == number),
    }
}

fn film_of(env: &Env, camera: i32, number: i32) -> Option<Quality> {
    let all = lenses(&session(env));
    film(&all.get(usize::try_from(camera).ok()?)?.sizes(PRIVATE), number)
}

fn profile(env: &Env, camera: i32, number: i32) -> Result<Ref, Thrown> {
    let Some(Quality { size: (width, height), bits, .. }) = film_of(env, camera, number) else {
        return Err(env.throw("java/lang/RuntimeException", "Error retrieving camcorder profile params"));
    };
    let film = (SECONDS, number, MP4, H264, bits, RATE, width, height, AAC, SOUND_BITS, SOUND_RATE, CHANNELS);
    env.new_object("android/media/CamcorderProfile", "(IIIIIIIIIIII)V", film)
}

fn profiles(env: &Env, camera: i32, number: i32, _advanced: bool) -> Result<Ref, Thrown> {
    /// The plain profile of H.264, a quarter of the colors, 8 bits and no HDR.
    const PLAIN: (i32, i32, i32, i32) = (1, 0, 8, 0);
    /// `AACObjectLC`.
    const LC: i32 = 2;
    let Some(Quality { size: (width, height), bits, .. }) = film_of(env, camera, number) else {
        return Ok(Ref::NULL);
    };
    let (video, sound) =
        ("android/media/EncoderProfiles$VideoProfile", "android/media/EncoderProfiles$AudioProfile");
    let pictures = java::array(env, video, [()], |()| {
        let (profile, colors, depth, hdr) = PLAIN;
        env.new_object(video, "(IIIIIIIII)V", (H264, width, height, RATE, bits, profile, colors, depth, hdr))
    })?;
    // A film that runs faster has no sound.
    let voices = (!(LAPSE..FAST).contains(&number)).then_some(());
    let voices = java::array(env, sound, voices, |()| {
        env.new_object(sound, "(IIIII)V", (AAC, CHANNELS, SOUND_RATE, SOUND_BITS, LC))
    })?;
    let types =
        "(II[Landroid/media/EncoderProfiles$VideoProfile;[Landroid/media/EncoderProfiles$AudioProfile;)V";
    env.new_object("android/media/EncoderProfiles", types, (SECONDS, MP4, pictures, voices))
}

/// `CameraProfile.QUALITY_LOW`, `QUALITY_MEDIUM` and `QUALITY_HIGH` of JPEG files.
const FILES: [i32; 3] = [70, 80, 90];

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/media/CamcorderProfile")
        .method("native_has_camcorder_profile", "(II)Z", |env: &Env, camera: i32, number: i32| {
            film_of(env, camera, number).is_some()
        })
        .method("native_get_camcorder_profile", "(II)Landroid/media/CamcorderProfile;", profile)
        .method("native_get_camcorder_profiles", "(IIZ)Landroid/media/EncoderProfiles;", profiles);
    reg.class("android/media/CameraProfile")
        .method("native_get_num_image_encoding_quality_levels", "(I)I", |_: &Env, _camera: i32| {
            FILES.len() as i32
        })
        .method("native_get_image_encoding_quality_level", "(II)I", |_: &Env, _camera: i32, n: i32| {
            usize::try_from(n).ok().and_then(|n| FILES.get(n)).copied().unwrap_or(-1)
        });
    for class in ["CamcorderProfile", "CameraProfile"] {
        nothing(reg, &format!("android/media/{class}"), &[("native_init", "()V")]);
    }
    // Nobody measures the app.
    nothing(reg, "android/media/MediaMetrics", &[("native_submit_bytebuffer", "(Ljava/nio/ByteBuffer;I)I")]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_camera_has_the_films_of_its_sizes() {
        let sizes = [(1280, 720), (640, 480), (320, 240)];
        let size = |number| film(&sizes, number).map(|film| film.size);
        assert_eq!((size(0), size(1)), (Some((320, 240)), Some((1280, 720))));
        assert_eq!((size(5), size(6), size(9)), (Some((1280, 720)), None, Some((640, 480))));
        assert_eq!((size(1001), size(2001), size(14)), (Some((1280, 720)), None, None));
        assert_eq!(film(&[], 1), None);
    }
}
