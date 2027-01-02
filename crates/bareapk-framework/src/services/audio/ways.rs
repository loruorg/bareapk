//! Where sound goes, for those who listen to the service: a headset that comes or goes, and the loudspeaker for calls.

use bareapk_control::phone::Change;
use bareapk_vm::{Env, Ref, Thrown};

use super::volumes::{HIGHEST, OF_PHONE, given};
use crate::natives::media::outlets;
use crate::services::activity::broadcasts::{self, Options, broadcasts, put_int};
use crate::services::given::Audience;
use crate::services::{interface, media_router};
use crate::session::{Session, session};

/// Those who hear where sound goes: all sound, and that of calls.
#[derive(Default)]
pub(super) struct Watchers {
    /// `IAudioRoutesObserver`s.
    pub ways: Audience,
    /// `ICommunicationDeviceDispatcher`s.
    pub calls: Audience,
}

/// `AudioRoutesInfo`. A new one names the loudspeaker.
pub(super) fn routes(env: &Env) -> Result<Ref, Thrown> {
    /// `MAIN_HEADSET`.
    const HEADSET: i32 = 1;
    let routes = env.new_object("android/media/AudioRoutesInfo", "()V", ())?;
    if outlets::has_headset(&session(env).device.phone()) {
        env.set_field(routes, "mainType", HEADSET)?;
    }
    Ok(routes)
}

/// Tells those who talk when another loudspeaker than before is the one for calls.
pub(super) fn tell_calls(env: &Env, session: &Session) -> Result<(), Thrown> {
    let Some(now) = outlets::news_for_calls(session) else { return Ok(()) };
    let tell = |one| env.call(one, "dispatchCommunicationDeviceChanged", "(I)V", (now,));
    env.vm().extension::<Watchers>().calls.tell(env, tell)
}

/// Adds one who wants to hear that. It knows the one of now.
pub(super) fn watch_calls(env: &Env, session: &Session, listener: Ref) -> Result<(), Thrown> {
    tell_calls(env, session)?;
    env.vm().extension::<Watchers>().calls.add(env, listener, ())
}

pub(crate) const HEADSET_PLUG: &str = "android.intent.action.HEADSET_PLUG";

/// The broadcast about the socket for a headset. Each new receiver gets it too, once there was a headset.
pub(crate) fn headset_intent(env: &Env) -> Result<Ref, Thrown> {
    let is_in = outlets::has_headset(&session(env).device.phone());
    let intent =
        env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (env.new_string(HEADSET_PLUG)?,))?;
    put_int(env, intent, "state", is_in.into())?;
    put_int(env, intent, "microphone", 1)?;
    for (name, value) in [("portName", outlets::HEADSET.name), ("address", "")] {
        let types = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "putExtra", types, (env.new_string(name)?, env.new_string(value)?))?;
    }
    // `Intent.FLAG_RECEIVER_REGISTERED_ONLY`.
    env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (0x4000_0000,))?;
    Ok(intent)
}

/// Tells all apps that a headset has come or gone, and sets the volumes that the phone says now.
pub(crate) fn announce(env: &Env, change: &Change) -> Result<(), Thrown> {
    let session = session(env);
    if outlets::moves(change) {
        let now = routes(env)?;
        let types = "(Landroid/media/AudioRoutesInfo;)V";
        let ways = &env.vm().extension::<Watchers>().ways;
        ways.tell(env, |one| env.call(one, "dispatchAudioRoutesChanged", types, (now,)))?;
        // Nobody can hear a call from a headset that is gone.
        outlets::choose_for_calls(&session, 0);
        tell_calls(env, &session)?;
        media_router::tell_change(env)?;
        if broadcasts::exist(env.vm()) {
            let options = Options { sticky: true, ..Options::of_system() };
            broadcasts(env).send(env, headset_intent(env)?, options)?;
        }
    }
    for (stream, field) in OF_PHONE {
        if change.has(&format!("audio.volumes.{field}")) {
            let volume = given(&change.phone.audio.volumes, stream).unwrap_or(HIGHEST[stream]);
            let values = (stream as i32, volume, 0, env.new_string(session.app.package())?);
            let service = interface(env, "audio")?;
            env.call::<()>(service, "setStreamVolume", "(IIILjava/lang/String;)V", values)?;
        }
    }
    Ok(())
}
