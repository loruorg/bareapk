//! Which window gets keys and touches.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bareapk_control::{Event, LogLevel};
use bareapk_vm::{Env, Global, Ref, Thrown};

use super::{
    FIRST_SYSTEM, FLAG_NOT_FOCUSABLE, FLAG_NOT_TOUCH_MODAL, FLAG_NOT_TOUCHABLE, FLAG_WATCH_OUTSIDE_TOUCH,
    Window, Windows,
};
use crate::natives::os::remote;
use crate::natives::view::input::{Channel, InputEvent, Key};
use crate::processes::Errand;
use crate::session::session;

/// How long a key waits for a window. After this time a phone says that the app does not answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// A window that gets a touch, and where it is.
#[derive(Clone)]
pub(crate) struct Touched {
    pub channel: Arc<Channel>,
    pub left: i32,
    pub top: i32,
}

/// The activity in front.
#[derive(Default)]
pub(super) struct Front {
    token: Option<Global>,
    /// Keys that came before it had a window.
    waiting: Vec<(Instant, Key)>,
}

impl Front {
    /// If windows of `owner` can have the focus. Without any activity, all can.
    pub fn is_owner(&self, env: &Env, owner: Ref) -> bool {
        self.token.as_ref().is_none_or(|t| t.get(env) == owner)
    }
}

/// A window of this process wants the mouse alone, or no longer. The list of windows is in the first process.
pub(crate) fn capture(env: &Env, token: Ref, on: bool) -> Result<(), Thrown> {
    let session = session(env);
    if session.other().is_none() {
        super::windows(env).capture(env, token, on);
        return Ok(());
    }
    let packed = remote::pack(env, |parcel| {
        env.call::<()>(parcel, "writeStrongBinder", "(Landroid/os/IBinder;)V", (token,))?;
        env.call(parcel, "writeInt", "(I)V", (i32::from(on),))
    })?;
    session.processes.ask_first(Errand::Capture(packed)).map_err(|why| env.throw_state(&why))
}

/// Does what [`capture`] of another process has packed.
pub(crate) fn asked_to_capture(env: &Env, parcel: Ref) -> Result<(), Thrown> {
    let token = env.call(parcel, "readStrongBinder", "()Landroid/os/IBinder;", ())?;
    let on = env.call::<i32>(parcel, "readInt", "()I", ())? != 0;
    super::windows(env).capture(env, token, on);
    Ok(())
}

impl Windows {
    /// An activity comes to the front. Keys are for its windows from now on, also when none is there yet.
    pub fn set_front(&self, env: &Env, token: Ref) {
        // Tests go on after the last activity, and then open another one.
        self.left.store(false, Ordering::Relaxed);
        {
            let mut list = self.list.lock();
            self.front.lock().token = Some(env.global(token));
            list.iter_mut().for_each(|w| w.in_front = w.owner.get(env) == token);
        }
        self.update_focus();
    }

    /// The window of the host has the focus or not. Input of a controller needs the focus too.
    pub fn set_host_focus(&self, focused: bool) {
        if self.away.swap(!focused, Ordering::Relaxed) == focused {
            self.update_focus();
        }
    }

    /// The user leaves the app, so the focus goes to something else on the screen.
    pub fn leave(&self) {
        self.left.store(true, Ordering::Relaxed);
        self.update_focus();
    }

    /// If the user works with touches and not with keys.
    pub fn is_touched(&self) -> bool {
        !self.by_keys.load(Ordering::Relaxed)
    }

    /// Changes between touches and keys, for all windows together. A window that comes later asks for it.
    pub fn set_touched(&self, on: bool) {
        if self.by_keys.swap(!on, Ordering::Relaxed) == on {
            let list = self.list.lock();
            let channels = list.iter().filter_map(|w| w.channel.as_ref());
            channels.for_each(|c| c.send(InputEvent::TouchMode(on)));
        }
    }

    fn is_unseen(&self) -> bool {
        self.left.load(Ordering::Relaxed) || self.away.load(Ordering::Relaxed)
    }

    /// The highest visible window of the front activity or of the system that wants keys has the focus.
    pub(super) fn update_focus(&self) {
        let mut list = self.list.lock();
        let unseen = self.is_unseen();
        let is_front = |w: &Window| w.in_front || w.kind >= FIRST_SYSTEM;
        let wants =
            |w: &Window| !unseen && w.visible && is_front(w) && w.style.flags & FLAG_NOT_FOCUSABLE == 0;
        let top = list.iter().rposition(wants);
        // A window without the focus never has the mouse, so it loses the mouse first.
        let next = top.and_then(|n| list[n].channel.clone());
        let is_next = |captor: &Arc<Channel>| next.as_ref().is_some_and(|next| Arc::ptr_eq(next, captor));
        let loser = self.captor.lock().take_if(|captor| !is_next(captor));
        if let Some(channel) = &loser {
            channel.send(InputEvent::Capture(false));
        }
        for (n, window) in list.iter_mut().enumerate() {
            let focused = Some(n) == top;
            if focused != window.focused {
                window.focused = focused;
                if let Some(channel) = &window.channel {
                    channel.send(InputEvent::Focus(focused));
                }
            }
        }
        if let Some(channel) = top.and_then(|n| list[n].channel.as_ref()) {
            let waiting = std::mem::take(&mut self.front.lock().waiting);
            for (_, key) in waiting.into_iter().filter(|(since, _)| since.elapsed() < PATIENCE) {
                channel.send(InputEvent::Key(key));
            }
        }
        drop(list);
        if loser.is_some() {
            self.session.host.event(Event::PointerCapture { on: false });
        }
    }

    /// A window wants the mouse alone, or no longer. Only the window with the focus can have it.
    pub fn capture(&self, env: &Env, token: Ref, on: bool) {
        {
            let list = self.list.lock();
            let focused = list.iter().find(|w| w.focused).and_then(|w| w.channel.clone());
            let Some(channel) = focused.filter(|c| c.is_named(env, token)) else {
                let text = "A window without the focus asks for the pointer capture.";
                self.session.log.write(0, LogLevel::Warn, "InputDispatcher".into(), text.into());
                return;
            };
            let mut captor = self.captor.lock();
            if captor.is_some() == on {
                return;
            }
            channel.send(InputEvent::Capture(on));
            *captor = on.then_some(channel);
        }
        self.session.host.event(Event::PointerCapture { on });
    }

    /// The way to the window that has the mouse alone.
    pub fn captor(&self) -> Option<Arc<Channel>> {
        self.captor.lock().clone()
    }

    /// The way to the window with the focus.
    pub fn focused(&self) -> Option<Arc<Channel>> {
        self.list.lock().iter().find(|w| w.focused).and_then(|w| w.channel.clone())
    }

    /// Sends a key to the window with the focus. False if there is none, and none will come.
    pub fn send_key(&self, key: Key) -> bool {
        let list = self.list.lock();
        if let Some(channel) = list.iter().find(|w| w.focused).and_then(|w| w.channel.as_ref()) {
            channel.send(InputEvent::Key(key));
            return true;
        }
        let mut front = self.front.lock();
        let will_come = front.token.is_some() && !self.is_unseen();
        if will_come {
            front.waiting.push((Instant::now(), key));
        }
        will_come
    }

    /// The window that a finger at this place touches, and those that want to know of touches outside of them. An activity
    /// that is about to close lies above the one in front and gets none.
    pub fn touched(&self, x: f32, y: f32) -> (Option<Touched>, Vec<Touched>) {
        let mut outside = Vec::new();
        let list = self.list.lock();
        let front = list.iter().position(|w| w.visible && w.in_front);
        let closes = |at: usize, w: &Window| {
            w.kind < FIRST_SYSTEM && !w.in_front && front.is_some_and(|front| at > front)
        };
        let seen = list.iter().enumerate().rev().filter(|(at, w)| w.visible && !closes(*at, w));
        for (_, window) in seen {
            let Some(channel) =
                window.channel.clone().filter(|_| window.style.flags & FLAG_NOT_TOUCHABLE == 0)
            else {
                continue;
            };
            let (left, top, right, bottom) = window.frame;
            let inside = x >= left as f32 && y >= top as f32 && x < right as f32 && y < bottom as f32;
            let found = Touched { channel, left, top };
            // A window that takes keys takes all touches too, unless it says otherwise.
            if inside || window.style.flags & (FLAG_NOT_FOCUSABLE | FLAG_NOT_TOUCH_MODAL) == 0 {
                return (Some(found), outside);
            }
            if window.style.flags & FLAG_WATCH_OUTSIDE_TOUCH != 0 {
                outside.push(found);
            }
        }
        (None, outside)
    }
}
