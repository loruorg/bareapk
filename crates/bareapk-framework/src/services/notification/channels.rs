//! Channels of notifications and their groups. A person can say for each channel how loud it is, so an app cannot change much
//! of one that exists.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use crate::java;

const TEXT: &str = "()Ljava/lang/String;";
/// `NotificationChannel.DEFAULT_CHANNEL_ID`, which apps have that know no channels.
const DEFAULT: &str = "miscellaneous";
/// `NotificationManager.IMPORTANCE_NONE` and `IMPORTANCE_MAX`.
const BLOCKED: i32 = 0;
const MOST_IMPORTANT: i32 = 5;
/// `NotificationManager.VISIBILITY_NO_OVERRIDE`.
const NO_VISIBILITY: i32 = -1000;

struct Channel {
    id: String,
    /// `NotificationChannel`.
    object: Arc<Global>,
    /// A channel that comes back has the choices from before.
    is_deleted: bool,
}

struct Group {
    id: String,
    /// `NotificationChannelGroup`.
    object: Arc<Global>,
}

#[derive(Default)]
pub(super) struct Channels {
    channels: Mutex<Vec<Channel>>,
    groups: Mutex<Vec<Group>>,
}

fn text(env: &Env, object: Ref, method: &str) -> Result<Option<String>, Thrown> {
    java::string(env, env.call(object, method, TEXT, ())?)
}

fn importance(env: &Env, channel: Ref) -> Result<i32, Thrown> {
    env.call(channel, "getImportance", "()I", ())
}

impl Channels {
    fn channel(&self, env: &Env, id: &str, with_deleted: bool) -> Ref {
        let channels = self.channels.lock();
        let found = channels.iter().find(|c| c.id == id && (with_deleted || !c.is_deleted));
        found.map_or(Ref::NULL, |c| c.object.get(env))
    }

    fn group(&self, env: &Env, id: &str) -> Ref {
        self.groups.lock().iter().find(|g| g.id == id).map_or(Ref::NULL, |g| g.object.get(env))
    }

    /// A copy of a channel, or null.
    pub fn get(&self, env: &Env, id: Option<String>) -> Result<Ref, Thrown> {
        java::copy(env, self.channel(env, &id.unwrap_or_default(), false))
    }

    /// `ParceledListSlice` with copies of all channels.
    pub fn list(&self, env: &Env) -> Result<Ref, Thrown> {
        let all: Vec<_> =
            self.channels.lock().iter().filter(|c| !c.is_deleted).map(|c| c.object.clone()).collect();
        let list = java::list(env, all, |o| java::copy(env, o.get(env)))?;
        java::slice(env, list)
    }

    /// Adds the channels of a `ParceledListSlice`. Those that exist keep most of what they are.
    pub fn add(&self, env: &Env, slice: Ref, passes_quiet: bool) -> Result<(), Thrown> {
        java::for_each(env, env.call(slice, "getList", "()Ljava/util/List;", ())?, |channel| {
            let id = text(env, channel, "getId")?.unwrap_or_default();
            let group = text(env, channel, "getGroup")?;
            if let Some(group) = &group
                && self.group(env, group).is_null()
            {
                return Err(env.throw_argument("NotificationChannelGroup doesn't exist"));
            }
            let old = self.channel(env, &id, true);
            if !old.is_null() {
                self.change(env, &id, old, channel)?;
                return Ok(());
            }
            if !(BLOCKED..=MOST_IMPORTANT).contains(&importance(env, channel)?) {
                return Err(env.throw_argument("Invalid importance level"));
            }
            let kept = java::copy(env, channel)?;
            // These belong to the person who uses the device.
            if !passes_quiet {
                env.call::<()>(kept, "setBypassDnd", "(Z)V", (false,))?;
            }
            env.call::<()>(kept, "setLockscreenVisibility", "(I)V", (NO_VISIBILITY,))?;
            let new = Channel { id, object: Arc::new(env.global(kept)), is_deleted: false };
            self.channels.lock().push(new);
            Ok(())
        })
    }

    fn change(&self, env: &Env, id: &str, old: Ref, new: Ref) -> Result<(), Thrown> {
        self.channels.lock().iter_mut().filter(|c| c.id == id).for_each(|c| c.is_deleted = false);
        // An app can make its channel less important, and only the person can make it more important.
        let wanted = importance(env, new)?;
        if wanted < importance(env, old)? {
            env.call::<()>(old, "setImportance", "(I)V", (wanted,))?;
        }
        let name: Ref = env.call(new, "getName", "()Ljava/lang/CharSequence;", ())?;
        env.call::<()>(old, "setName", "(Ljava/lang/CharSequence;)V", (name,))?;
        let about: Ref = env.call(new, "getDescription", TEXT, ())?;
        env.call::<()>(old, "setDescription", "(Ljava/lang/String;)V", (about,))?;
        // A channel can come into a group, but it stays there.
        let group: Ref = env.call(new, "getGroup", TEXT, ())?;
        if !group.is_null() && text(env, old, "getGroup")?.is_none() {
            env.call::<()>(old, "setGroup", "(Ljava/lang/String;)V", (group,))?;
        }
        Ok(())
    }

    /// Removes a channel. Gives false if there was none.
    pub fn delete(&self, env: &Env, id: &str) -> Result<bool, Thrown> {
        if id == DEFAULT {
            return Err(env.throw_argument("Cannot delete default channel"));
        }
        let mut channels = self.channels.lock();
        let found = channels.iter_mut().find(|c| c.id == id && !c.is_deleted);
        Ok(found.map(|c| c.is_deleted = true).is_some())
    }

    /// Adds the groups of a `ParceledListSlice`, or changes their names.
    pub fn add_groups(&self, env: &Env, slice: Ref) -> Result<(), Thrown> {
        java::for_each(env, env.call(slice, "getList", "()Ljava/util/List;", ())?, |group| {
            let id = text(env, group, "getId")?.unwrap_or_default();
            let object = Arc::new(env.global(java::copy(env, group)?));
            let mut groups = self.groups.lock();
            match groups.iter_mut().find(|g| g.id == id) {
                Some(old) => old.object = object,
                None => groups.push(Group { id, object }),
            }
            Ok(())
        })
    }

    /// The channels of a group.
    fn members(&self, env: &Env, group: &str) -> Result<Vec<(String, Arc<Global>)>, Thrown> {
        let all: Vec<_> = {
            let channels = self.channels.lock();
            channels.iter().filter(|c| !c.is_deleted).map(|c| (c.id.clone(), c.object.clone())).collect()
        };
        let mut out = Vec::new();
        for (id, object) in all {
            if text(env, object.get(env), "getGroup")?.as_deref() == Some(group) {
                out.push((id, object));
            }
        }
        Ok(out)
    }

    /// A copy of a group with its channels.
    fn whole(&self, env: &Env, id: &str, object: Ref) -> Result<Ref, Thrown> {
        let out = java::copy(env, object)?;
        let channels = java::list(env, self.members(env, id)?, |(_, c)| java::copy(env, c.get(env)))?;
        env.call::<()>(out, "setChannels", "(Ljava/util/List;)V", (channels,))?;
        Ok(out)
    }

    pub fn get_group(&self, env: &Env, id: Option<String>) -> Result<Ref, Thrown> {
        let id = id.unwrap_or_default();
        let object = self.group(env, &id);
        if object.is_null() { Ok(object) } else { self.whole(env, &id, object) }
    }

    pub fn list_groups(&self, env: &Env) -> Result<Ref, Thrown> {
        let all: Vec<_> = self.groups.lock().iter().map(|g| (g.id.clone(), g.object.clone())).collect();
        let list = java::list(env, all, |(id, object)| self.whole(env, &id, object.get(env)))?;
        java::slice(env, list)
    }

    /// Removes a group with its channels, and gives their names.
    pub fn delete_group(&self, env: &Env, id: &str) -> Result<Vec<String>, Thrown> {
        let lost: Vec<String> = self.members(env, id)?.into_iter().map(|(id, _)| id).collect();
        self.groups.lock().retain(|g| g.id != id);
        self.channels.lock().iter_mut().filter(|c| lost.contains(&c.id)).for_each(|c| c.is_deleted = true);
        Ok(lost)
    }

    /// Why a notification for a channel is not shown, if there is a reason.
    pub fn refusal(&self, env: &Env, id: Option<&str>) -> Result<Option<&'static str>, Thrown> {
        let channel = id.map_or(Ref::NULL, |id| self.channel(env, id, false));
        if channel.is_null() {
            return Ok(Some("No Channel found"));
        }
        if importance(env, channel)? == BLOCKED {
            return Ok(Some("Suppressing notification from a blocked channel"));
        }
        let group = text(env, channel, "getGroup")?.map_or(Ref::NULL, |id| self.group(env, &id));
        let is_blocked = !group.is_null() && env.call::<bool>(group, "isBlocked", "()Z", ())?;
        Ok(is_blocked.then_some("Suppressing notification from a blocked group"))
    }
}
