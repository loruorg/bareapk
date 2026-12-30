//! The question if an app may route the network of the device. Each app here has a network of its own, so the answer is no.

use bareapk_vm::{Env, Ref, Thrown};

use super::ui::{self, Dialog};

/// The package that asks on a phone.
pub(super) const PACKAGE: &str = "com.android.vpndialogs";

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let screen = env.global(activity);
    let ok = ui::text(env, activity, "ok")?;
    let dialog = Dialog {
        title: "No VPN here",
        message: Some("This app is alone on its device, so it cannot route the network of other apps."),
        yes: Some(&ok),
        ..Dialog::default()
    };
    ui::dialog(env, activity, &dialog, move |env, _| ui::finish(env, screen.get(env), Ref::NULL))
}
