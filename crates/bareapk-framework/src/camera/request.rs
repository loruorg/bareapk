//! What an app can ask of a picture, and what it hears about a picture that was made.

use bareapk_control::phone::Facing;

use super::data::{Data, tag};
use super::of_phone::{FRAME, Lens, ZOOM};

/// What an app gets from `createDefaultRequest` for a template, which is one of `CameraDevice.TEMPLATE_*`.
pub(crate) fn default_request(lens: &Lens, template: i32) -> Data {
    /// `TEMPLATE_RECORD` and `TEMPLATE_VIDEO_SNAPSHOT`.
    const FILMS: [i32; 2] = [3, 4];
    let (focal, aperture) = lens.usual_lens();
    let (w, h) = lens.size;
    // A lens that can move follows what is in front of it, for films more slowly.
    let focus = match lens.facing {
        Facing::Back if FILMS.contains(&template) => 3u8,
        Facing::Back => 4,
        _ => 0,
    };
    let mut d = Data::default();
    d.set("blackLevel.lock", &[0u8])
        .set("colorCorrection.aberrationMode", &[1u8])
        .set("colorCorrection.mode", &[1u8])
        .set("control.aeAntibandingMode", &[3u8])
        .set("control.aeExposureCompensation", &[0])
        .set("control.aeLock", &[0u8])
        .set("control.aeMode", &[1u8])
        .set("control.aePrecaptureTrigger", &[0u8])
        .set("control.aeTargetFpsRange", &[if FILMS.contains(&template) { 30 } else { 15 }, 30])
        .set("control.afMode", &[focus])
        .set("control.afTrigger", &[0u8])
        .set("control.awbLock", &[0u8])
        .set("control.awbMode", &[1u8])
        .set("control.captureIntent", &[template.clamp(1, 6) as u8])
        .set("control.effectMode", &[0u8])
        .set("control.mode", &[1u8])
        .set("control.sceneMode", &[0u8])
        .set("control.videoStabilizationMode", &[0u8])
        .set("control.zoomRatio", &[1.0f32])
        .set("distortionCorrection.mode", &[0u8])
        .set("edge.mode", &[1u8])
        .set("flash.mode", &[0u8])
        .set("hotPixel.mode", &[1u8])
        .set("jpeg.orientation", &[0])
        .set("jpeg.quality", &[95u8])
        .set("jpeg.thumbnailQuality", &[85u8])
        .set("jpeg.thumbnailSize", &[320, 240])
        .set("lens.aperture", &[aperture])
        .set("lens.filterDensity", &[0.0f32])
        .set("lens.focalLength", &[focal])
        .set("lens.focusDistance", &[0.0f32])
        .set("lens.opticalStabilizationMode", &[0u8])
        .set("noiseReduction.mode", &[1u8])
        .set("scaler.cropRegion", &[0, 0, w, h])
        .set("scaler.rotateAndCrop", &[0u8])
        .set("sensor.exposureTime", &[10_000_000i64])
        .set("sensor.frameDuration", &[FRAME])
        .set("sensor.sensitivity", &[100])
        .set("sensor.testPatternMode", &[0])
        .set("shading.mode", &[1u8])
        .set("statistics.faceDetectMode", &[0u8])
        .set("statistics.hotPixelMapMode", &[0u8])
        .set("statistics.lensShadingMapMode", &[0u8])
        .set("tonemap.mode", &[1u8]);
    d
}

/// How much larger than the whole picture an app wants the middle: by the ratio, and by a part of the sensor as before Android 11.
pub(crate) fn zoom(lens: &Lens, request: &Data) -> f32 {
    let ratio = request.get::<f32>("control.zoomRatio").unwrap_or(1.0);
    let part = match request.all::<i32>("scaler.cropRegion")[..] {
        [_, _, w, h] if w > 0 && h > 0 => (lens.size.0 as f32 / w as f32).min(lens.size.1 as f32 / h as f32),
        _ => 1.0,
    };
    (ratio * part).clamp(1.0, ZOOM)
}

/// What the automatic parts of a camera do, from picture to picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Automatic {
    /// The app has started the focus and has not taken that back.
    is_focused: bool,
}

/// How a picture was made, for a request and the time at which it began.
pub(crate) fn result(request: &Data, auto: &mut Automatic, time: i64) -> Data {
    /// Values of `afTrigger` and `aePrecaptureTrigger`.
    const START: u8 = 1;
    const CANCEL: u8 = 2;
    let mut d = request.clone();
    match request.get::<u8>("control.afTrigger") {
        Some(START) => auto.is_focused = true,
        Some(CANCEL) => auto.is_focused = false,
        _ => {}
    }
    // `INACTIVE`, `PASSIVE_FOCUSED` and `FOCUSED_LOCKED`. What the camera sees is always sharp.
    let focus = match request.get::<u8>("control.afMode") {
        None | Some(0 | 5) => 0u8,
        Some(_) if auto.is_focused => 4,
        Some(3 | 4) => 2,
        Some(_) => 0,
    };
    // `PRECAPTURE` for the picture that asks for it, then `CONVERGED`, or `LOCKED`.
    let light = match (request.get::<u8>("control.aePrecaptureTrigger"), request.get::<u8>("control.aeLock"))
    {
        _ if request.get::<u8>("control.aeMode") == Some(0) => 0u8,
        (Some(START), _) => 5,
        (_, Some(1)) => 3,
        _ => 2,
    };
    let white = if request.get::<u8>("control.awbLock") == Some(1) { 3u8 } else { 2 };
    // `READY`, or `FIRED` when the app wants it for this picture, or the lamp is on.
    let has_fired = matches!(request.get::<u8>("flash.mode"), Some(1 | 2))
        || request.get::<u8>("control.aeMode") == Some(3);
    d.set("control.afState", &[focus])
        .set("control.aeState", &[light])
        .set("control.awbState", &[white])
        .set("flash.state", &[if has_fired { 3u8 } else { 2 }])
        .set("lens.state", &[0u8])
        .set("lens.focusRange", &[10.0f32, 0.0])
        .set("request.pipelineDepth", &[2u8])
        .set("sensor.timestamp", &[time])
        .set("sensor.rollingShutterSkew", &[20_000_000i64])
        .set("statistics.sceneFlicker", &[0u8]);
    d
}

/// The numbers of what an app can want, and of what it hears.
pub(crate) fn keys(lens: &Lens) -> (Vec<u32>, Vec<u32>) {
    let request = default_request(lens, 1);
    let result = result(&request, &mut Automatic::default(), 0);
    // An app can name parts of the picture, and hears them again. Without a wish they are not there.
    let parts = ["android.control.aeRegions", "android.control.afRegions"];
    let parts = parts.into_iter().take(if lens.facing == Facing::Back { 2 } else { 1 }).filter_map(tag);
    let with_parts = |mut tags: Vec<u32>| {
        tags.extend(parts.clone());
        tags
    };
    (with_parts(request.tags()), with_parts(result.tags()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wish_for_a_zoom_has_two_forms() {
        let phone = bareapk_control::Phone::read(&serde_json::json!({
            "cameras": [{ "facing": "back", "width": 4000, "height": 3000 }]
        }));
        let lens = Lens::new(0, &phone.unwrap().cameras.unwrap()[0]);
        let mut request = default_request(&lens, 1);
        assert_eq!(zoom(&lens, &request), 1.0);
        request.set("scaler.cropRegion", &[1000, 750, 2000, 1500]);
        assert_eq!(zoom(&lens, &request), 2.0);
        request.set("control.zoomRatio", &[1.5f32]);
        assert_eq!(zoom(&lens, &request), 3.0);
        request.set("control.zoomRatio", &[9.0f32]).set("scaler.cropRegion", &[0, 0, 0, 0]);
        assert_eq!(zoom(&lens, &request), ZOOM);
    }

    #[test]
    fn a_camera_finds_its_focus() {
        let (mut auto, mut request) = (Automatic::default(), Data::default());
        request.set("control.afMode", &[4u8]).set("control.aeMode", &[1u8]);
        let mut states = |request: &Data| {
            let d = result(request, &mut auto, 7);
            (d.get::<u8>("control.afState").unwrap(), d.get::<u8>("control.aeState").unwrap())
        };
        assert_eq!(states(&request), (2, 2));
        request.set("control.afTrigger", &[1u8]).set("control.aePrecaptureTrigger", &[1u8]);
        assert_eq!(states(&request), (4, 5));
        // It stays so without a new wish.
        request.set("control.afTrigger", &[0u8]).set("control.aePrecaptureTrigger", &[0u8]);
        assert_eq!(states(&request), (4, 2));
        request.set("control.afTrigger", &[2u8]);
        assert_eq!(states(&request), (2, 2));
    }
}
