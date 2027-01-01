//! `dumpsys display`, and what other services say about the screen.

use crate::device::ScreenState;

/// `Display.COLOR_MODE_*`.
fn colors(screen: &ScreenState) -> &'static str {
    if screen.is_wide_color { "[0, 7, 9]" } else { "[0]" }
}

fn modes(screen: &ScreenState) -> String {
    let (width, height) = screen.upright;
    let one = |(at, rate): (usize, &f32)| {
        let others: Vec<f32> =
            screen.rates.iter().enumerate().filter(|(n, _)| *n != at).map(|(_, r)| *r).collect();
        format!(
            "{{id={}, width={width}, height={height}, fps={rate:?}, alternativeRefreshRates={others:?}, \
             supportedHdrTypes={:?}}}",
            at + 1,
            screen.hdr
        )
    };
    let all: Vec<String> = screen.rates.iter().enumerate().map(one).collect();
    format!("[{}]", all.join(", "))
}

fn rect((left, top, right, bottom): (i32, i32, i32, i32)) -> String {
    format!("Rect({left}, {top} - {right}, {bottom})")
}

/// The hole and the corners, for a screen that has them.
fn shape(screen: &ScreenState) -> String {
    let mut out = String::new();
    if let Some(hole) = screen.hole {
        let [left, top, right, bottom] = screen.hole_insets;
        out += &format!(
            ", cutout DisplayCutout{{insets={} boundingRect={}}}",
            rect((left, top, right, bottom)),
            rect(hole)
        );
    }
    if screen.corner_radius > 0 {
        let (r, (w, h)) = (screen.corner_radius, screen.size);
        let corners = [
            ("TopLeft", r, r),
            ("TopRight", w - r, r),
            ("BottomRight", w - r, h - r),
            ("BottomLeft", r, h - r),
        ];
        let corners = corners
            .map(|(at, x, y)| format!("RoundedCorner{{position={at}, radius={r}, center=Point({x}, {y})}}"));
        out += &format!(", roundedCorners RoundedCorners{{[{}]}}", corners.join(", "));
    }
    out
}

pub(super) fn display(screen: &ScreenState) -> String {
    let ((w, h), (wide, high)) = (screen.size, screen.upright);
    let (long, short, turn, density) = (w.max(h), w.min(h), screen.rotation, screen.density);
    let (rate, mode, dots) = (screen.rates[screen.rate], screen.rate + 1, screen.dots);
    let (modes, colors, state) = (modes(screen), colors(screen), if screen.is_on { "ON" } else { "OFF" });
    let hdr = format!(
        "HdrCapabilities{{mSupportedHdrTypes={:?}, mMaxLuminance=500.0, mMaxAverageLuminance=500.0, mMinLuminance=0.0}}",
        screen.hdr
    );
    let (left, top, right, bottom) = screen.free;
    format!(
        "DISPLAY MANAGER (dumpsys display)\n  mStableDisplaySize=Point({wide}, {high})\n  \
         mViewports=[DisplayViewport{{type=INTERNAL, valid=true, displayId=0, uniqueId='local:0', physicalPort=0, \
         orientation={turn}, logicalFrame=Rect(0, 0 - {w}, {h}), physicalFrame=Rect(0, 0 - {w}, {h}), deviceWidth={w}, \
         deviceHeight={h}}}]\n\nDisplay Devices: size=1\n  DisplayDeviceInfo{{\"Built-in Screen\": uniqueId=\"local:0\", \
         {wide} x {high}, modeId {mode}, renderFrameRate {rate:?}, defaultModeId {mode}, supportedModes {modes}, colorMode 0, \
         supportedColorModes {colors}, hdrCapabilities {hdr}, density {density}, {:?} x {:?} dpi{}, rotation 0, type INTERNAL, \
         state {state}}}\n\nLogical Displays: size=1\n  mOverrideDisplayInfo=DisplayInfo{{\"Built-in Screen\", displayId 0, \
         real {w} x {h}, largest app {long} x {long}, smallest app {short} x {short}, mode {mode}, {rate:?} fps, modes {modes}, \
         hdrCapabilities {hdr}, rotation {turn}, state {state}, app {} x {}, density {density} ({:?} x {:?}) dpi, \
         supportedColorModes {colors}}}\n\nDisplay Power State:\n  mScreenState={state}\n  mScreenBrightness={:?}\n",
        dots.0,
        dots.1,
        shape(screen),
        right - left,
        bottom - top,
        dots.0,
        dots.1,
        screen.brightness,
    )
}

/// The first part of `dumpsys window`.
pub(super) fn of_windows(screen: &ScreenState) -> String {
    let ((w, h), (wide, high)) = (screen.size, screen.upright);
    let (left, top, right, bottom) = screen.free;
    format!(
        "WINDOW MANAGER DISPLAY CONTENTS (dumpsys window displays)\n  Display: mDisplayId=0\n    init={wide}x{high} {}dpi \
         cur={w}x{h} app={}x{} rng={}x{}-{}x{}\n",
        screen.density,
        right - left,
        bottom - top,
        w.min(h),
        w.min(h),
        w.max(h),
        w.max(h)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_says_all_about_its_screen() {
        let phone = ScreenState {
            size: (2400, 1080),
            free: (118, 0, 2400, 1017),
            rotation: 1,
            dots: (428.6, 429.1),
            rates: vec![60.0, 120.0],
            rate: 1,
            hole: Some((489, 0, 591, 118)),
            hole_insets: [118, 0, 0, 0],
            corner_radius: 102,
            hdr: vec![2, 3],
            is_wide_color: true,
            ..ScreenState::plain((1080, 2400), 420, 60.0)
        };
        let text = display(&phone);
        for part in [
            "modeId 2, renderFrameRate 120.0",
            "{id=1, width=1080, height=2400, fps=60.0, alternativeRefreshRates=[120.0], supportedHdrTypes=[2, 3]}",
            "density 420, 428.6 x 429.1 dpi, cutout DisplayCutout{insets=Rect(118, 0 - 0, 0)",
            "RoundedCorner{position=BottomRight, radius=102, center=Point(2298, 978)}",
            "real 2400 x 1080, largest app 2400 x 2400",
            "app 2282 x 1017, density 420 (428.6 x 429.1) dpi",
            "supportedColorModes [0, 7, 9]",
        ] {
            assert!(text.contains(part), "{part} is not in {text}");
        }
        assert!(
            of_windows(&phone)
                .contains("init=1080x2400 420dpi cur=2400x1080 app=2282x1017 rng=1080x1080-2400x2400")
        );
    }

    #[test]
    fn a_plain_screen_has_no_hole() {
        let text = display(&ScreenState::plain((411, 914), 160, 60.0));
        assert!(!text.contains("cutout") && !text.contains("roundedCorners"));
        assert!(text.contains("density 160 (160.0 x 160.0) dpi") && text.contains("mode 1, 60.0 fps"));
    }
}
