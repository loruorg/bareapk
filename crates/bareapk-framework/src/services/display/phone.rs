//! The objects by which Android describes the screen of a phone: its rates, the hole for the camera, its corners and its shape.

use bareapk_control::phone::Screen;
use bareapk_vm::{Env, Ref, Thrown};

use crate::device::State;
use crate::device::screen::{Side, place_of, rates, side_of};
use crate::java;

/// `Display.COLOR_MODE_DEFAULT`, `COLOR_MODE_SRGB` and `COLOR_MODE_DISPLAY_P3`.
const NARROW: [i32; 1] = [0];
const WIDE: [i32; 3] = [0, 7, 9];
/// Candela per square meter, at most and on average, where a screen does not say them.
const LUMINANCE: f32 = 500.0;
/// `WindowInsets.Type.DISPLAY_CUTOUT`.
const CUTOUT: i32 = 1 << 7;

/// The width and height of the phone held upright.
fn upright(state: &State) -> (i32, i32) {
    (state.display.width as i32, state.display.height as i32)
}

/// Real dots per inch, across and down. A phone that says one of them has the same in the other direction.
pub(super) fn dots(state: &State) -> (f32, f32) {
    let (screen, usual) = (&state.phone.screen, state.display.density as f32);
    let of = |own: Option<f64>, other: Option<f64>| own.or(other).map_or(usual, |dots| dots as f32);
    (of(screen.x_dpi, screen.y_dpi), of(screen.y_dpi, screen.x_dpi))
}

/// `Display.HdrCapabilities.HDR_TYPE_*`.
pub(super) fn hdr(state: &State) -> Vec<i32> {
    state.phone.screen.hdr.iter().flatten().map(|kind| kind.number()).collect()
}

pub(super) fn is_wide(state: &State) -> bool {
    state.phone.screen.is_wide_color == Some(true)
}

pub(super) fn corner_radius(state: &State) -> i32 {
    state.phone.screen.corner_radius.unwrap_or_default() as i32
}

/// Whether somebody has said anything about the screen.
fn is_given(state: &State) -> bool {
    state.phone.screen != Screen::default()
}

/// Fills in `DisplayInfo` what a phone says about its screen.
pub(super) fn describe(env: &Env, state: &State, out: Ref) -> Result<(), Thrown> {
    let (screen, now) = (&state.phone.screen, state.display.refresh_rate);
    let (across, down) = dots(state);
    env.set_field(out, "physicalXDpi", across)?;
    env.set_field(out, "physicalYDpi", down)?;

    let (rates, hdr, (width, height)) = (rates(screen, now), hdr(state), upright(state));
    let number = place_of(now, &rates) as i32 + 1;
    env.set_field(out, "modeId", number)?;
    env.set_field(out, "defaultModeId", number)?;
    java::set_known(env, out, "renderFrameRate", now)?;
    let all: Vec<usize> = (0..rates.len()).collect();
    let modes = java::array(env, "android/view/Display$Mode", all, |at| {
        let others: Vec<f32> = rates.iter().enumerate().filter(|(n, _)| *n != at).map(|(_, r)| *r).collect();
        let (others, hdr) = (env.new_array_from(&others)?, env.new_array_from(&hdr)?);
        let arguments = (at as i32 + 1, width, height, rates[at], others, hdr);
        env.new_object("android/view/Display$Mode", "(IIIF[F[I)V", arguments)
    })?;
    env.set_field(out, "supportedModes", modes)?;
    env.set_field(out, "presentationDeadlineNanos", (1e9 / f64::from(now)) as i64)?;
    let colors: &[i32] = if is_wide(state) { &WIDE } else { &NARROW };
    env.set_field(out, "supportedColorModes", env.new_array_from(colors)?)?;
    if !is_given(state) {
        return Ok(());
    }
    let hdr = env.new_array_from(&hdr)?;
    let class = "android/view/Display$HdrCapabilities";
    let hdr = env.new_object(class, "([IFFF)V", (hdr, LUMINANCE, LUMINANCE, 0.0f32))?;
    env.set_field(out, "hdrCapabilities", hdr)?;
    env.set_field(out, "displayCutout", cutout(env, state)?)?;
    env.set_field(out, "roundedCorners", corners(env, state)?)?;
    java::set_known(env, out, "displayShape", shape(env, state)?)
}

/// `DisplayCutout` as the phone is held now. Null without a hole.
fn cutout(env: &Env, state: &State) -> Result<Ref, Thrown> {
    let Some(hole) = state.phone.screen.hole() else { return Ok(Ref::NULL) };
    let (left, top, right, bottom) = hole;
    let (width, height) = upright(state);
    let place = format!("M{left},{top} H{right} V{bottom} H{left} Z @left");
    let text = match side_of(hole, (width, height)) {
        Side::Left => format!("{place} @bind_left_cutout"),
        Side::Top => place,
        Side::Right => format!("{place} @bind_right_cutout"),
        // Such a path counts from the lower edge.
        Side::Bottom => {
            let (top, bottom) = (top - height, bottom - height);
            format!("@bottom M{left},{top} H{right} V{bottom} H{left} Z @left")
        }
    };
    let none: Ref = env.static_field("android/graphics/Insets", "NONE")?;
    let arguments = (env.new_string(&text)?, width, height, state.scale(), none);
    let types = "(Ljava/lang/String;IIFLandroid/graphics/Insets;)Landroid/view/DisplayCutout;";
    let cutout: Ref = env.call_static("android/view/DisplayCutout", "fromSpec", types, arguments)?;
    let types = "(IIII)Landroid/view/DisplayCutout;";
    env.call(cutout, "getRotated", types, (width, height, 0, state.rotation()))
}

/// `RoundedCorners` as the phone is held now.
fn corners(env: &Env, state: &State) -> Result<Ref, Thrown> {
    let radius = corner_radius(state);
    if radius == 0 {
        return env.static_field("android/view/RoundedCorners", "NO_ROUNDED_CORNERS");
    }
    let (width, height) = state.size();
    let places = [
        (radius, radius),
        (width - radius, radius),
        (width - radius, height - radius),
        (radius, height - radius),
    ];
    let all = java::array(env, "android/view/RoundedCorner", (0..).zip(places), |(at, (x, y)): (i32, _)| {
        env.new_object("android/view/RoundedCorner", "(IIII)V", (at, radius, x, y))
    })?;
    env.new_object("android/view/RoundedCorners", "([Landroid/view/RoundedCorner;)V", (all,))
}

/// `DisplayShape` as the phone is held now: a rectangle. The corners are said apart from it.
fn shape(env: &Env, state: &State) -> Result<Ref, Thrown> {
    let (width, height) = upright(state);
    let types = "(IIZ)Landroid/view/DisplayShape;";
    let class = "android/view/DisplayShape";
    let shape: Ref = env.call_static(class, "createDefaultDisplayShape", types, (width, height, false))?;
    env.call(shape, "setRotation", "(I)Landroid/view/DisplayShape;", (state.rotation(),))
}

/// Tells `InsetsState` of the hole, the corners and the shape. Its frame is known already.
pub(crate) fn fill_insets(env: &Env, state: &State, out: Ref) -> Result<(), Thrown> {
    if !is_given(state) {
        return Ok(());
    }
    env.call::<()>(out, "setRoundedCorners", "(Landroid/view/RoundedCorners;)V", (corners(env, state)?,))?;
    env.call::<()>(out, "setDisplayShape", "(Landroid/view/DisplayShape;)V", (shape(env, state)?,))?;
    let cutout = cutout(env, state)?;
    if cutout.is_null() {
        return Ok(());
    }
    env.call::<()>(out, "setDisplayCutout", "(Landroid/view/DisplayCutout;)V", (cutout,))?;
    let (width, height) = state.size();
    let [left, top, right, bottom] = state.hole_insets();
    // The strips of the screen beside the hole, in the order in which Android numbers them.
    let strips = [
        (left, (0, 0, left, height)),
        (top, (0, 0, width, top)),
        (right, (width - right, 0, width, height)),
        (bottom, (0, height - bottom, width, height)),
    ];
    for (at, (_, frame)) in (0i32..).zip(strips).filter(|(_, (inset, _))| *inset > 0) {
        let class = "android/view/InsetsSource";
        let id: i32 =
            env.call_static(class, "createId", "(Ljava/lang/Object;II)I", (Ref::NULL, at, CUTOUT))?;
        let types = "(II)Landroid/view/InsetsSource;";
        let source: Ref = env.call(out, "getOrCreateSource", types, (id, CUTOUT))?;
        env.call::<Ref>(source, "setFrame", "(IIII)Landroid/view/InsetsSource;", frame)?;
        env.call::<Ref>(source, "setVisible", "(Z)Landroid/view/InsetsSource;", (true,))?;
    }
    Ok(())
}
