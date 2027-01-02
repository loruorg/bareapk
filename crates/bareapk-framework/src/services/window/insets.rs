//! What the bars and the hole of a phone leave for windows.

use bareapk_vm::{Env, Ref, Thrown};

use super::{NAVIGATION_BARS, STATUS_BARS, WINDOWING_FULLSCREEN};
use crate::device::{Frame, State, new_rect};
use crate::services::display::phone;

/// `InsetsSource.FLAG_SUPPRESS_SCRIM`: a window draws no veil there. A handle is seen without one.
const FLAG_SUPPRESS_SCRIM: i32 = 1;

/// The bars of the system and the size of the screen, as `InsetsState` has them. A window sees the bars that it asks for.
pub(super) fn fill_insets(env: &Env, state: &State, types: i32, out: Ref) -> Result<(), Thrown> {
    let (width, height) = state.size();
    let frame = new_rect(env, 0, 0, width, height)?;
    env.call::<()>(out, "setDisplayFrame", "(Landroid/graphics/Rect;)V", (frame,))?;
    phone::fill_insets(env, state, out)?;
    let bars = [(STATUS_BARS, state.status_bar()), (NAVIGATION_BARS, state.navigation_bar())];
    for (index, (kind, place)) in bars.into_iter().enumerate() {
        let Some((left, top, right, bottom)) = place else { continue };
        let source = env.new_object("android/view/InsetsSource", "(II)V", (index as i32 + 1, kind))?;
        let rect = new_rect(env, left, top, right, bottom)?;
        let text = "(Landroid/graphics/Rect;)Landroid/view/InsetsSource;";
        env.call::<Ref>(source, "setFrame", text, (rect,))?;
        env.call::<Ref>(source, "setVisible", "(Z)Landroid/view/InsetsSource;", (types & kind != 0,))?;
        if kind == NAVIGATION_BARS && !state.has_buttons() {
            env.call::<Ref>(source, "setFlags", "(I)Landroid/view/InsetsSource;", (FLAG_SUPPRESS_SCRIM,))?;
        }
        env.call::<()>(out, "addSource", "(Landroid/view/InsetsSource;)V", (source,))?;
    }
    Ok(())
}

/// Lets `WindowLayout` of the platform compute where a window goes.
pub(super) fn compute_frames(
    env: &Env,
    state: &State,
    params: Ref,
    insets: Ref,
    size: (i32, i32),
    types: i32,
    frames: Ref,
) -> Result<Frame, Thrown> {
    let (width, height) = state.size();
    let safe = env.new_object("android/graphics/Rect", "()V", ())?;
    env.call::<()>(insets, "getDisplayCutoutSafe", "(Landroid/graphics/Rect;)V", (safe,))?;
    let bounds = new_rect(env, 0, 0, width, height)?;
    let layout = env.new_object("android/view/WindowLayout", "()V", ())?;
    let text = "(Landroid/view/WindowManager$LayoutParams;Landroid/view/InsetsState;Landroid/graphics/Rect;\
                Landroid/graphics/Rect;IIIIFLandroid/window/ClientWindowFrames;)V";
    let arguments =
        (params, insets, safe, bounds, WINDOWING_FULLSCREEN, size.0, size.1, types, 1.0f32, frames);
    env.call::<()>(layout, "computeFrames", text, arguments)?;
    let frame: Ref = env.field(frames, "frame")?;
    let edge = |name: &str| env.field::<i32>(frame, name);
    Ok((edge("left")?, edge("top")?, edge("right")?, edge("bottom")?))
}
