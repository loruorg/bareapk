//! Where the sound of a call goes. The app chooses between the ear and the speaker, as on a phone with no headset. Both are the
//! sound of the computer.

use bareapk_vm::{Env, Ref, Thrown};

use super::link::{result, tell};
use super::{Call, Calls, DONE, Link};
use crate::java;

/// `CallAudioState.ROUTE_EARPIECE`, `ROUTE_SPEAKER` and `ROUTE_WIRED_OR_EARPIECE`.
pub(super) const EARPIECE: i32 = 1;
pub(super) const SPEAKER: i32 = 8;
const NOT_SPEAKER: i32 = 5;
/// `CallEndpoint.TYPE_EARPIECE` and `TYPE_SPEAKER`.
const TYPES: [(i32, &str); 2] = [(1, "Earpiece"), (4, "Speaker")];

impl Calls {
    /// `CallEndpoint` for the ear and for the speaker. The app compares them, so they stay the same.
    fn endpoints(&self, env: &Env) -> Result<[Ref; 2], Thrown> {
        if self.endpoints.get().is_none() {
            let new = |(kind, name): (i32, &str)| {
                let arguments = (env.new_string(name)?, kind);
                env.new_object("android/telecom/CallEndpoint", "(Ljava/lang/CharSequence;I)V", arguments)
            };
            let (ear, speaker) = (new(TYPES[0])?, new(TYPES[1])?);
            let _ = self.endpoints.set([env.global(ear), env.global(speaker)]);
        }
        let known = self.endpoints.get().ok_or_else(|| env.throw_state("no endpoints for calls"))?;
        Ok(known.each_ref().map(|one| one.get(env)))
    }

    /// Tells the app where the sound of a call goes and where it could go.
    pub(super) fn tell_sound(&self, env: &Env, call: &Call) -> Result<(), Thrown> {
        const ONE: &str = "Landroid/telecom/CallEndpoint;";
        let id = env.new_string(&call.id)?;
        let both = self.endpoints(env)?;
        let now = both[usize::from(call.route == SPEAKER)];
        let all = java::list(env, both, Ok)?;
        match &call.link {
            Link::Waiting(_) => Ok(()),
            Link::Service(service) => {
                let arguments = (false, call.route, EARPIECE | SPEAKER);
                let state = env.new_object("android/telecom/CallAudioState", "(ZII)V", arguments)?;
                let of = |kind: &str| format!("Ljava/lang/String;{kind}");
                let state_type = of("Landroid/telecom/CallAudioState;");
                tell(env, service, "onCallAudioStateChanged", &state_type, (id, state, Ref::NULL))?;
                tell(env, service, "onCallEndpointChanged", &of(ONE), (id, now, Ref::NULL))?;
                let list = of("Ljava/util/List;");
                tell(env, service, "onAvailableCallEndpointsChanged", &list, (id, all, Ref::NULL))?;
                tell(env, service, "onMuteStateChanged", &of("Z"), (id, false, Ref::NULL))
            }
            Link::Events(events) => {
                let to = events.get(env);
                let of = |kind: &str| format!("(Ljava/lang/String;{kind})V");
                env.call::<()>(to, "onCallEndpointChanged", &of(ONE), (id, now))?;
                env.call::<()>(to, "onAvailableCallEndpointsChanged", &of("Ljava/util/List;"), (id, all))?;
                env.call::<()>(to, "onMuteStateChanged", &of("Z"), (id, false))
            }
        }
    }

    /// The app chooses a way. One that the device does not have changes nothing.
    pub(super) fn set_route(&self, env: &Env, id: &str, route: i32) -> Result<(), Thrown> {
        let route = if route == NOT_SPEAKER { EARPIECE } else { route };
        if route == EARPIECE || route == SPEAKER {
            self.change(id, |call| call.route = route);
        }
        self.find(id).map_or(Ok(()), |call| self.tell_sound(env, &call))
    }

    /// The same with a `CallEndpoint`, and with an answer.
    pub(super) fn set_endpoint(&self, env: &Env, id: &str, to: Ref, answer: Ref) -> Result<(), Thrown> {
        let kind: i32 = env.call(to, "getEndpointType", "()I", ())?;
        let Some(at) = TYPES.iter().position(|(known, _)| *known == kind) else {
            return result(env, answer, 1);
        };
        result(env, answer, DONE)?;
        self.set_route(env, id, [EARPIECE, SPEAKER][at])
    }
}
