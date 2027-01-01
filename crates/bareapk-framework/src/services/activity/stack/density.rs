//! The window of the host gets another size or density while activities live.
//!
//! An activity that does not take another density by itself is made again, as on a phone. But the density of a phone hardly ever
//! changes, so nobody tests what an app does then, and many games end their process together with their activity. Such an app
//! keeps its density. Its screen gets fewer or more pixels in place of that, and the window scales the picture.

use bareapk_vm::{Env, Ref, Thrown};

use super::changes::taken_by;
use super::{Stack, State};
use crate::services::package::info::is_game;

/// `ActivityInfo.CONFIG_DENSITY`.
const DENSITY: i32 = 0x1000;
/// Views in views. More than any app has.
const MOST_DEPTH: usize = 100;

/// Whether another density would end an activity of this process that draws by itself. Only its own process can look into it.
pub(crate) fn is_any_fragile(env: &Env) -> Result<bool, Thrown> {
    let types = "()Landroid/app/ActivityThread;";
    let thread: Ref = env.call_static("android/app/ActivityThread", "currentActivityThread", types, ())?;
    let all: Ref = env.field(thread, "mActivities")?;
    for at in 0..env.call::<i32>(all, "size", "()I", ())? {
        let record: Ref = env.call(all, "valueAt", "(I)Ljava/lang/Object;", (at,))?;
        let (activity, info): (Ref, Ref) =
            (env.field(record, "activity")?, env.field(record, "activityInfo")?);
        if activity.is_null() || env.call::<bool>(activity, "isFinishing", "()Z", ())? {
            continue;
        }
        if taken_by(env, info)? & DENSITY == 0 && draws_by_itself(env, activity)? {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Stack {
    /// Gives the app a screen for a window of this size and density. `is_fragile` tells whether an activity of another process
    /// [is](is_any_fragile).
    pub fn fit_window(
        &self,
        env: &Env,
        (width, height, density): (u32, u32, u32),
        is_fragile: bool,
    ) -> Result<(), Thrown> {
        let present = self.session.device.state().display.density;
        let screen = if density == present || !is_fragile && !self.keeps_density(env)? {
            (width, height, density)
        } else {
            (rescaled(width, density, present), rescaled(height, density, present), present)
        };
        self.change_device(env, move |state| {
            (state.display.width, state.display.height, state.display.density) = screen;
        })
    }

    /// Whether another density would make an activity again that may not come back from that. One that nobody sees now counts
    /// too, because it hears of the change later.
    fn keeps_density(&self, env: &Env) -> Result<bool, Thrown> {
        let living: Vec<_> = {
            let records = self.records.lock();
            let made = records.list.iter().filter(|r| r.state != State::Waiting && !r.finishing);
            made.map(|r| r.info.clone()).collect()
        };
        if is_game(&self.session.app.manifest) {
            for info in living {
                if taken_by(env, info.get(env))? & DENSITY == 0 {
                    return Ok(true);
                }
            }
        }
        is_any_fragile(env)
    }
}

/// Whether an activity draws its picture without views, as games do that say nothing about themselves.
fn draws_by_itself(env: &Env, activity: Ref) -> Result<bool, Thrown> {
    if env.is_instance(activity, env.find_class("android/app/NativeActivity")?) {
        return Ok(true);
    }
    let window: Ref = env.call(activity, "getWindow", "()Landroid/view/Window;", ())?;
    let all: Ref = env.call(window, "peekDecorView", "()Landroid/view/View;", ())?;
    Ok(!all.is_null() && has_large_surface(env, all, area(env, all)?, 0)?)
}

/// Whether a `SurfaceView` fills more than half of the window. One that has no size yet counts, because most fill it.
fn has_large_surface(env: &Env, view: Ref, whole: i64, depth: usize) -> Result<bool, Thrown> {
    // `View.VISIBLE`.
    if depth > MOST_DEPTH || env.call::<i32>(view, "getVisibility", "()I", ())? != 0 {
        return Ok(false);
    }
    if env.is_instance(view, env.find_class("android/view/SurfaceView")?) {
        return Ok(!env.call::<bool>(view, "isLaidOut", "()Z", ())? || area(env, view)? * 2 > whole);
    }
    if env.is_instance(view, env.find_class("android/view/ViewGroup")?) {
        for n in 0..env.call::<i32>(view, "getChildCount", "()I", ())? {
            let child: Ref = env.call(view, "getChildAt", "(I)Landroid/view/View;", (n,))?;
            if !child.is_null() && has_large_surface(env, child, whole, depth + 1)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn area(env: &Env, view: Ref) -> Result<i64, Thrown> {
    let side = |name: &str| env.call::<i32>(view, name, "()I", ()).map(i64::from);
    Ok(side("getWidth")? * side("getHeight")?)
}

/// Pixels of one density in another one.
fn rescaled(pixels: u32, from: u32, to: u32) -> u32 {
    let (pixels, from, to) = (u64::from(pixels), u64::from(from.max(1)), u64::from(to));
    ((pixels * to + from / 2) / from).clamp(1, i32::MAX as u64) as u32
}

#[cfg(test)]
mod tests {
    use super::rescaled;

    #[test]
    fn a_length_keeps_its_size() {
        assert_eq!((rescaled(822, 320, 160), rescaled(411, 160, 320)), (411, 822));
        assert_eq!((rescaled(1001, 320, 480), rescaled(3, 960, 72)), (1502, 1));
        assert_eq!(rescaled(u32::MAX, 1, u32::MAX), i32::MAX as u32);
    }
}
