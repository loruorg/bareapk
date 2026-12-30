//! The question which certificate of the device an app may use to sign in. The device has none, and the app hears so.

use bareapk_vm::{Env, Ref, Thrown};

use super::ui::{self, Dialog};

/// `KeyChain.ACTION_CHOOSER`.
pub(super) const ACTION: &str = "com.android.keychain.CHOOSER";

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let intent = ui::intent(env, activity)?;
    let extras: Ref = env.call(intent, "getExtras", "()Landroid/os/Bundle;", ())?;
    let response = if extras.is_null() {
        Ref::NULL
    } else {
        let types = "(Ljava/lang/String;)Landroid/os/IBinder;";
        let binder: Ref = env.call(extras, "getBinder", types, (env.new_string("response")?,))?;
        let types = "(Landroid/os/IBinder;)Landroid/security/IKeyChainAliasCallback;";
        env.call_static("android/security/IKeyChainAliasCallback$Stub", "asInterface", types, (binder,))?
    };
    let (screen, response) = (env.global(activity), env.global(response));
    let ok = ui::text(env, activity, "ok")?;
    let dialog = Dialog {
        title: "No certificates found",
        message: Some("The app asks for a certificate to sign in with. This device has none."),
        yes: Some(&ok),
        ..Dialog::default()
    };
    ui::dialog(env, activity, &dialog, move |env, _| {
        if let Some(response) = response.get(env).non_null() {
            env.call::<()>(response, "alias", "(Ljava/lang/String;)V", (Ref::NULL,))?;
        }
        ui::finish(env, screen.get(env), Ref::NULL)
    })
}
