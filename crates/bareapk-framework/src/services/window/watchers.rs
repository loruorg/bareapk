//! `IDisplayWindowListener`: tools that want to know when the screen has another size, rotation or language.

use bareapk_vm::{Env, Ref, Thrown};

use crate::services::display::DEFAULT_DISPLAY;
use crate::services::given::Audience;
use crate::session::Session;

#[derive(Default)]
struct Watchers(Audience);

/// Gives the displays that are there already. The displays of apps do not count, because a tool watches the screen.
pub(super) fn add(env: &Env, listener: Ref) -> Result<Ref, Thrown> {
    env.vm().extension::<Watchers>().0.add(env, listener, ())?;
    env.new_array_from(&[DEFAULT_DISPLAY])
}

pub(super) fn remove(env: &Env, listener: Ref) {
    env.vm().extension::<Watchers>().0.remove(env, listener);
}

/// The device has another configuration.
pub(super) fn tell(env: &Env, session: &Session) -> Result<(), Thrown> {
    let all = env.vm().extension::<Watchers>();
    if all.0.is_empty() {
        return Ok(());
    }
    let configuration = session.device.configuration(env)?;
    let types = "(ILandroid/content/res/Configuration;)V";
    all.0.tell(env, |listener| {
        env.call(listener, "onDisplayConfigurationChanged", types, (DEFAULT_DISPLAY, configuration))
    })
}
