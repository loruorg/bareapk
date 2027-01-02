//! The players of the app, which say what they do. Tools look here if something plays.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};
use parking_lot::Mutex;

use crate::java;
use crate::natives::os::binder;
use crate::services::given::Given;

/// `AudioPlaybackConfiguration.PLAYER_STATE_*`. Higher numbers of an event say something else, such as another loudspeaker.
const STATES: [&str; 5] = ["released", "idle", "started", "paused", "stopped"];
const RELEASED: i32 = 0;
const IDLE: i32 = 1;
/// The name of an `AudioPlaybackConfiguration.PLAYER_TYPE_*`.
fn name_of(kind: i32) -> &'static str {
    match kind {
        1 => "android.media.AudioTrack",
        2 => "android.media.MediaPlayer",
        3 => "android.media.SoundPool",
        11 => "OpenSL ES AudioPlayer (Buffer Queue)",
        12 => "OpenSL ES AudioPlayer (URI/FD)",
        13 => "AAudio",
        _ => "unknown",
    }
}

struct Player {
    number: i32,
    pid: i32,
    kind: i32,
    session: i32,
    state: i32,
    /// `AudioAttributes` as text.
    attributes: String,
    /// `IPlayer`. Nobody hears of the end of its process once it is collected.
    _object: Option<Given>,
}

#[derive(Default)]
pub(super) struct Players {
    /// The last number that was given, and the players.
    list: Mutex<(i32, Vec<Player>)>,
}

fn text_of(env: &Env, attributes: Ref) -> Result<String, Thrown> {
    Ok(java::string(env, attributes)?.unwrap_or_default())
}

impl Players {
    /// A number for something that reports what it does.
    pub fn number(&self) -> i32 {
        let mut list = self.list.lock();
        list.0 += 1;
        list.0
    }

    /// Takes the `PlayerBase.PlayerIdCard` of a new player and gives its number.
    pub fn add(self: &Arc<Self>, env: &Env, card: Ref) -> Result<i32, Thrown> {
        let number = self.number();
        if card.is_null() {
            return Ok(number);
        }
        let attributes = text_of(env, env.field(card, "mAttributes")?)?;
        let (kind, session) = (env.field(card, "mPlayerType")?, env.field(card, "mSessionId")?);
        let pid = binder::calling_pid(env);
        let object = Given::new(env, env.field(card, "mIPlayer")?);
        let _object = Some(object.clone());
        self.list.lock().1.push(Player { number, pid, kind, session, state: IDLE, attributes, _object });
        // A process that is gone plays nothing.
        let own = Arc::downgrade(self);
        object.when_gone(env, move |_| {
            if let Some(own) = own.upgrade() {
                own.remove(number);
            }
        })?;
        Ok(number)
    }

    fn with(&self, number: i32, change: impl FnOnce(&mut Player)) {
        if let Some(player) = self.list.lock().1.iter_mut().find(|p| p.number == number) {
            change(player);
        }
    }

    pub fn event(&self, number: i32, event: i32) {
        match event {
            RELEASED => self.remove(number),
            1..=4 => self.with(number, |p| p.state = event),
            _ => {}
        }
    }

    pub fn set_attributes(&self, env: &Env, number: i32, attributes: Ref) -> Result<(), Thrown> {
        let text = text_of(env, attributes)?;
        self.with(number, |p| p.attributes = text);
        Ok(())
    }

    pub fn set_session(&self, number: i32, session: i32) {
        self.with(number, |p| p.session = session);
    }

    pub fn remove(&self, number: i32) {
        self.list.lock().1.retain(|p| p.number != number);
    }

    /// A line for each player, as `dumpsys audio` has it.
    pub fn describe(&self, uid: u32) -> String {
        let line = |p: &Player| {
            let state = usize::try_from(p.state).ok().and_then(|at| STATES.get(at)).unwrap_or(&"unknown");
            format!(
                "  AudioPlaybackConfiguration piid:{} type:{} u/pid:{uid}/{} state:{state} attr:{} sessionId:{}\n",
                p.number,
                name_of(p.kind),
                p.pid,
                p.attributes,
                p.session
            )
        };
        self.list.lock().1.iter().map(line).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn players_say_what_they_do() {
        let players = Players::default();
        let add = |kind: i32| {
            let number = players.number();
            let attributes = "AudioAttributes: usage=USAGE_MEDIA".into();
            let player = Player { number, pid: 7, kind, session: 9, state: IDLE, attributes, _object: None };
            players.list.lock().1.push(player);
            number
        };
        let (first, second) = (add(1), add(2));
        players.event(first, 2);
        // The loudspeaker of a player is no state.
        players.event(first, 5);
        players.event(second, 0);
        let line = "  AudioPlaybackConfiguration piid:1 type:android.media.AudioTrack u/pid:10100/7 state:started \
                    attr:AudioAttributes: usage=USAGE_MEDIA sessionId:9\n";
        assert_eq!(players.describe(10100), line);
    }
}
