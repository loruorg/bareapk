//! Language and region.

use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_control::phone::Change;
use bareapk_vm::{Env, Ref, Thrown, Vm};

use super::Part;
use crate::screen;
use crate::services::activity::broadcasts::broadcasts;
use crate::services::activity::stack;
use crate::services::{clock, ui_mode};
use crate::session::{Session, session};

pub(super) const REGION: Part = Part { works: &["region"], fill, heard, announce, ..Part::new("region") };

const ZONE: &str = "persist.sys.timezone";

fn fill(_: &Arc<Vm>, session: &Session, phone: &mut Phone) {
    let (state, region) = (session.device.state(), &mut phone.region);
    region.locale.get_or_insert(state.locale);
    region.font_scale.get_or_insert(state.font_scale.into());
    if region.time_zone.is_none() {
        region.time_zone = session.os.property(ZONE);
    }
}

/// The class library asks for the zone again. `ActivityThread.updateTimeZone` does the same.
fn heard(env: &Env, change: &Change) -> Result<(), Thrown> {
    if !change.has("region.time_zone") {
        return Ok(());
    }
    let session = session(env);
    let zone = change.phone.region.time_zone.clone().or_else(|| session.options.time_zone.clone());
    let zone = zone.unwrap_or_else(super::build::usual_time_zone);
    session.os.set_property(ZONE, &zone).map_err(|e| env.throw_state(e.message()))?;
    env.call_static("java/util/TimeZone", "setDefault", "(Ljava/util/TimeZone;)V", (Ref::NULL,))
}

fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    let session = session(env);
    if change.has("region.locale") {
        let locale = change.phone.region.locale.clone().or_else(|| session.options.locale.clone());
        let locale = locale.unwrap_or_else(crate::device::host_locale);
        // The system keeps what it cannot write there: a tag that is too long for a property.
        let _ = session.os.set_property("persist.sys.locale", &locale);
        stack(env).change_device(env, move |state| state.locale = locale)?;
        broadcasts(env).send_system(env, "android.intent.action.LOCALE_CHANGED", |_| Ok(()))?;
    }
    if change.has("region.time_zone") {
        let zone = session.os.property(ZONE).unwrap_or_default();
        broadcasts(env).send_system(env, "android.intent.action.TIMEZONE_CHANGED", |intent| {
            let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
            let pair = (env.new_string("time-zone")?, env.new_string(&zone)?);
            env.call::<Ref>(intent, "putExtra", types, pair).map(drop)
        })?;
        // Seven in the morning is at another moment now.
        clock::time_changed(env, 0)?;
        ui_mode::time_changed(env)?;
    }
    if change.has("region.is_24_hour") {
        // Clocks write the time anew after this.
        broadcasts(env).send_system(env, "android.intent.action.TIME_SET", |_| Ok(()))?;
    }
    screen::of(env.vm()).bars.time_changed(env);
    Ok(())
}
