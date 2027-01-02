//! What a camera of the phone says about itself: `CameraCharacteristics`. The option `device.cameras` has the numbers that differ from
//! phone to phone, and the rest is what a camera of its level can do.

use bareapk_control::phone::{Camera, CameraLevel, Facing};

use super::data::Data;

/// Formats of pictures, as `HAL_PIXEL_FORMAT_*`: one that only the screen and a film need to read, a JPEG file, and brightness with
/// two parts of color.
pub(crate) const PRIVATE: i32 = 0x22;
pub(crate) const JPEG: i32 = 0x21;
pub(crate) const YUV: i32 = 0x23;

/// The largest zoom.
pub(crate) const ZOOM: f32 = 8.0;
/// 30 pictures in a second, in nanoseconds.
pub(crate) const FRAME: i64 = 33_333_333;
/// What a JPEG file takes longer, for each million pixels.
const STALL: i64 = 12_000_000;
/// The largest film.
const FILM: (i32, i32) = (3840, 2160);

/// Sizes that each app finds on a phone, the largest first.
const SIZES: [(i32, i32); 15] = [
    (3840, 2160),
    (2560, 1440),
    (1920, 1440),
    (1920, 1080),
    (1600, 1200),
    (1280, 960),
    (1280, 720),
    (1024, 768),
    (800, 600),
    (720, 480),
    (640, 480),
    (640, 360),
    (352, 288),
    (320, 240),
    (176, 144),
];

/// A camera with what nobody has said about it filled in.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Lens {
    /// Its place in the list of cameras.
    pub number: usize,
    pub facing: Facing,
    /// By how many degrees its picture is turned against the phone held upright.
    pub orientation: i32,
    /// Pixels of the sensor, along its long side first.
    pub size: (i32, i32),
    pub has_flash: bool,
    pub level: CameraLevel,
    focal_lengths: Vec<f32>,
    apertures: Vec<f32>,
    /// Millimeters.
    sensor: (f32, f32),
}

fn small(all: &[f64]) -> Vec<f32> {
    all.iter().map(|v| *v as f32).collect()
}

impl Lens {
    pub fn new(number: usize, camera: &Camera) -> Self {
        let is_front = camera.facing == Facing::Front;
        let usual = if is_front { (3264, 2448) } else { (4000, 3000) };
        let pixels = |own: Option<u64>, usual: i32| own.and_then(|v| i32::try_from(v).ok()).unwrap_or(usual);
        let size = (pixels(camera.width, usual.0), pixels(camera.height, usual.1));
        // One micrometer for each pixel, unless the sensor says its size.
        let wide = camera.sensor_width.map_or(size.0 as f32 / 1000.0, |v| v as f32);
        let high = camera.sensor_height.map_or(wide * size.1 as f32 / size.0 as f32, |v| v as f32);
        let list = |own: &Option<Vec<f64>>, usual: f32| match own {
            Some(all) if !all.is_empty() => small(all),
            _ => vec![usual],
        };
        let usual_level =
            if camera.facing == Facing::External { CameraLevel::External } else { CameraLevel::Limited };
        Self {
            number,
            facing: camera.facing,
            orientation: camera.orientation.map_or(if is_front { 270 } else { 90 }, |v| v as i32),
            size,
            has_flash: camera.has_flash.unwrap_or(camera.facing == Facing::Back),
            level: camera.level.unwrap_or(usual_level),
            // As wide as most phones see: 70 degrees along the long side. Makers give two digits.
            focal_lengths: list(&camera.focal_lengths, (wide * 71.0).round() / 100.0),
            apertures: list(&camera.apertures, 1.8),
            sensor: (wide, high),
        }
    }

    /// `CameraInfo.CAMERA_FACING_*` of the old interface. The new one counts the other way round.
    pub fn old_facing(&self) -> i32 {
        i32::from(self.facing == Facing::Front)
    }

    /// The sizes of its pictures in a format, the largest first.
    pub fn sizes(&self, format: i32) -> Vec<(i32, i32)> {
        let fits = |(w, h): &(i32, i32)| *w <= self.size.0 && *h <= self.size.1;
        let mut all: Vec<_> = SIZES.into_iter().filter(fits).collect();
        // A screen or a film never has as many pixels as the sensor.
        if !all.contains(&self.size) && (format != PRIVATE || self.size.0 <= FILM.0) {
            all.insert(0, self.size);
        }
        all
    }

    fn is_full(&self) -> bool {
        matches!(self.level, CameraLevel::Full | CameraLevel::Level3)
    }

    /// Everything that `CameraCharacteristics` has. `requests` and `results` are the numbers of what an app can want and hear.
    pub fn characteristics(&self, requests: &[u32], results: &[u32]) -> Data {
        let mut d = Data::default();
        let (w, h) = self.size;
        self.streams(&mut d);
        let has_focus = self.facing == Facing::Back;
        d.set("colorCorrection.availableAberrationModes", &[0u8, 1, 2])
            .set("control.aeAvailableAntibandingModes", &[0u8, 1, 2, 3])
            .set("control.aeAvailableModes", if self.has_flash { &[0u8, 1, 2, 3, 4][..] } else { &[0, 1] })
            .set("control.aeAvailableTargetFpsRanges", &[15, 15, 7, 30, 15, 30, 30, 30])
            .set("control.aeCompensationRange", &[-24, 24])
            .set("control.aeCompensationStep", &[1, 6])
            .set("control.aeLockAvailable", &[1u8])
            .set("control.afAvailableModes", if has_focus { &[0u8, 1, 2, 3, 4][..] } else { &[0] })
            .set("control.availableEffects", &[0u8])
            .set("control.availableModes", &[0u8, 1])
            .set("control.availableSceneModes", &[0u8])
            .set("control.availableVideoStabilizationModes", &[0u8])
            .set("control.awbAvailableModes", &[0u8, 1, 2, 3, 5, 6])
            .set("control.awbLockAvailable", &[1u8])
            .set("control.maxRegions", &[1, 0, i32::from(has_focus)])
            .set("control.zoomRatioRange", &[1.0, ZOOM])
            .set("distortionCorrection.availableModes", &[0u8])
            .set("edge.availableEdgeModes", &[0u8, 1, 2])
            .set("flash.info.available", &[u8::from(self.has_flash)])
            .set("hotPixel.availableHotPixelModes", &[0u8, 1, 2])
            .set("jpeg.availableThumbnailSizes", &[0, 0, 160, 120, 176, 144, 320, 240])
            .set("jpeg.maxSize", &[w * h / 2 * 3]);
        let facing = match self.facing {
            Facing::Front => 0u8,
            Facing::Back => 1,
            Facing::External => 2,
        };
        d.set("lens.facing", &[facing])
            .set("lens.info.availableApertures", &self.apertures)
            .set("lens.info.availableFilterDensities", &[0.0f32])
            .set("lens.info.availableFocalLengths", &self.focal_lengths)
            .set("lens.info.availableOpticalStabilization", &[0u8])
            .set("lens.info.focusDistanceCalibration", &[1u8])
            .set("lens.info.hyperfocalDistance", &[0.2f32])
            // Diopters, and 0 for a lens that cannot move.
            .set("lens.info.minimumFocusDistance", &[if has_focus { 10.0f32 } else { 0.0 }])
            .set("noiseReduction.availableNoiseReductionModes", &[0u8, 1, 2])
            .set("scaler.availableMaxDigitalZoom", &[ZOOM])
            .set("scaler.croppingType", &[0u8])
            .set("scaler.availableRotateAndCropModes", &[0u8])
            .set("sensor.availableTestPatternModes", &[0])
            .set("sensor.info.activeArraySize", &[0, 0, w, h])
            .set("sensor.info.preCorrectionActiveArraySize", &[0, 0, w, h])
            .set("sensor.info.pixelArraySize", &[w, h])
            .set("sensor.info.physicalSize", &[self.sensor.0, self.sensor.1])
            .set("sensor.info.sensitivityRange", &[50, 3200])
            .set("sensor.info.exposureTimeRange", &[13_000i64, 1_000_000_000])
            .set("sensor.info.maxFrameDuration", &[1_000_000_000i64])
            // Times are those of `System.nanoTime`, as for all other pictures.
            .set("sensor.info.timestampSource", &[0u8])
            .set("sensor.orientation", &[self.orientation])
            .set("shading.availableModes", &[0u8, 1])
            .set("statistics.info.availableFaceDetectModes", &[0u8])
            .set("statistics.info.availableHotPixelMapModes", &[0u8])
            .set("statistics.info.availableLensShadingMapModes", &[0u8])
            .set("statistics.info.maxFaceCount", &[0])
            // Each picture is as its request says, or nobody knows when a request has come through.
            .set("sync.maxLatency", &[if self.is_full() { 0 } else { -1 }])
            .set("tonemap.availableToneMapModes", &[1u8, 2])
            .set("tonemap.maxCurvePoints", &[64]);
        let level = match self.level {
            CameraLevel::Limited => 0u8,
            CameraLevel::Full => 1,
            CameraLevel::Level3 => 3,
            CameraLevel::External => 4,
        };
        // Pictures for all apps. A better one also takes wishes for the sensor and the colors, and many pictures in a row.
        let abilities: &[u8] = if self.is_full() { &[0, 1, 2, 5, 6] } else { &[0] };
        d.set("info.supportedHardwareLevel", &[level])
            .set("request.availableCapabilities", abilities)
            .set("request.maxNumOutputStreams", &[0, 3, 1])
            .set("request.maxNumInputStreams", &[0])
            .set("request.partialResultCount", &[1])
            .set("request.pipelineMaxDepth", &[4u8]);
        let numbers = |tags: &[u32]| tags.iter().map(|tag| *tag as i32).collect::<Vec<_>>();
        d.set("request.availableRequestKeys", &numbers(requests))
            .set("request.availableResultKeys", &numbers(results));
        // The list has itself in it.
        d.set::<i32>("request.availableCharacteristicsKeys", &[]);
        let own = numbers(&d.tags());
        d.set("request.availableCharacteristicsKeys", &own);
        d
    }

    fn streams(&self, d: &mut Data) {
        let (mut sizes, mut frames, mut stalls) = (Vec::new(), Vec::new(), Vec::new());
        for format in [PRIVATE, YUV, JPEG] {
            for (w, h) in self.sizes(format) {
                sizes.extend([format, w, h, 0]);
                let place = [i64::from(format), i64::from(w), i64::from(h)];
                let stall = if format == JPEG { i64::from(w) * i64::from(h) / 1_000_000 * STALL } else { 0 };
                frames.extend(place.into_iter().chain([FRAME]));
                stalls.extend(place.into_iter().chain([stall]));
            }
        }
        d.set("scaler.availableStreamConfigurations", &sizes)
            .set("scaler.availableMinFrameDurations", &frames)
            .set("scaler.availableStallDurations", &stalls);
    }

    /// The millimeters of a lens that sees as much on a film of 36 by 24 millimeters.
    pub fn as_on_film(&self, focal: f32) -> f32 {
        const FILM: f32 = 43.267;
        focal * FILM / self.sensor.0.hypot(self.sensor.1)
    }

    /// The millimeters and the aperture that the lens has without another wish.
    pub fn usual_lens(&self) -> (f32, f32) {
        (self.focal_lengths[0], self.apertures[0])
    }
}

#[cfg(test)]
mod tests {
    use bareapk_control::Phone;
    use serde_json::json;

    use super::*;

    fn lens(json: serde_json::Value) -> Lens {
        let phone = Phone::read(&json!({ "cameras": [json] })).unwrap();
        Lens::new(0, &phone.cameras.unwrap()[0])
    }

    #[test]
    fn a_camera_says_what_the_phone_says() {
        let back = lens(json!({
            "facing": "back", "width": 4080, "height": 3072, "focal_lengths": [6.9], "apertures": [1.68],
            "sensor_width": 9.8, "sensor_height": 7.4, "level": "level_3"
        }));
        let d = back.characteristics(&[1], &[2]);
        assert_eq!((d.get::<u8>("lens.facing"), d.get::<i32>("sensor.orientation")), (Some(1), Some(90)));
        assert_eq!(d.all::<i32>("sensor.info.activeArraySize"), [0, 0, 4080, 3072]);
        assert_eq!(
            (d.all::<f32>("sensor.info.physicalSize"), d.get::<f32>("lens.info.availableFocalLengths")),
            (vec![9.8, 7.4], Some(6.9))
        );
        assert_eq!(
            (d.get::<u8>("info.supportedHardwareLevel"), d.get::<u8>("flash.info.available")),
            (Some(3), Some(1))
        );
        assert_eq!(d.all::<i32>("request.availableCharacteristicsKeys").len(), d.len());
        // Each size has both times.
        let count = |name: &str| d.all::<i64>(name).len();
        assert_eq!(
            count("scaler.availableMinFrameDurations"),
            d.all::<i32>("scaler.availableStreamConfigurations").len()
        );
        assert_eq!(count("scaler.availableStallDurations"), count("scaler.availableMinFrameDurations"));
    }

    #[test]
    fn a_small_camera_has_small_pictures() {
        let front = lens(json!({ "facing": "front", "width": 1920, "height": 1080 }));
        assert_eq!((front.orientation, front.old_facing(), front.has_flash), (270, 1, false));
        assert_eq!(front.sizes(JPEG)[0], (1920, 1080));
        assert!(!front.sizes(PRIVATE).contains(&(1920, 1440)));
        let large = lens(json!({ "facing": "back" }));
        assert_eq!((large.sizes(JPEG)[0], large.sizes(PRIVATE)[0]), ((4000, 3000), (3840, 2160)));
    }
}
