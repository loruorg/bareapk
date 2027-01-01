//! Resources of the platform that the maker of a phone sets. An app and the classes of the platform read them by their names.

use std::collections::HashMap;
use std::sync::OnceLock;

use bareapk_apk::res::{AssetManager, Value, kind};
use bareapk_vm::Env;

use super::of_screen;

/// The package of the platform.
const PLATFORM: u32 = 1;
/// What a phone without a modem cannot do. `TelephonyManager` asks for these, also for the number of modems.
const OF_MODEM: [&str; 3] = ["config_voice_capable", "config_sms_capable", "config_mobile_data_capable"];

enum Given {
    /// On a screen that is higher than wide, and on another one. It stays for the session.
    Screen([Value; 2]),
    /// False when the phone has no modem now.
    Modem,
}

/// Values by the number of their resource.
#[derive(Default)]
struct All(OnceLock<HashMap<u32, Given>>);

/// The value that the phone gives to a resource of the platform.
pub(super) fn value(env: &Env, assets: &AssetManager, id: u32) -> Option<Value> {
    if id >> 24 != PLATFORM {
        return None;
    }
    let all = env.vm().extension::<All>();
    let all = all.0.get_or_init(|| {
        let Some(session) = crate::session::of(env.vm()) else { return HashMap::new() };
        let of_screen = of_screen::values(&session.device.state());
        let of_screen = of_screen.into_iter().map(|(kind, name, values)| (kind, name, Given::Screen(values)));
        let all = of_screen.chain(OF_MODEM.map(|name| ("bool", name, Given::Modem)));
        all.filter_map(|(kind, name, given)| Some((assets.find(name, kind, "android")?, given))).collect()
    });
    match all.get(&id)? {
        // `Configuration.ORIENTATION_LANDSCAPE`.
        Given::Screen([_, sideways]) if assets.config().orientation == 2 => Some(*sideways),
        Given::Screen([upright, _]) => Some(*upright),
        Given::Modem => {
            let slots = crate::session::of(env.vm())?.device.phone().sim.slots;
            (slots == Some(0)).then_some(Value { kind: kind::INT_BOOLEAN, data: 0 })
        }
    }
}
