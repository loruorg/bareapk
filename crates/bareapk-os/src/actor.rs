//! Users other than that of the app. `adb` and its shell have their own user on a device, but they run in the process of
//! the app here, so the user belongs to the calls of a thread.

use std::cell::Cell;

use crate::Os;
use crate::fs::Caller;

/// A user for permission checks and for the owner of new files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Actor {
    pub uid: u32,
    pub gid: u32,
    pub groups: &'static [u32],
}

thread_local! {
    static ACTOR: Cell<Option<Actor>> = const { Cell::new(None) };
}

/// Puts the user back, also after a panic.
struct Restore(Option<Actor>);

impl Drop for Restore {
    fn drop(&mut self) {
        ACTOR.set(self.0);
    }
}

/// Runs code whose calls on this thread are those of another user. `None` is the user of the app.
pub fn act_as<R>(actor: Option<Actor>, work: impl FnOnce() -> R) -> R {
    let _restore = Restore(ACTOR.replace(actor));
    work()
}

impl Os {
    /// Who makes the present call.
    pub(crate) fn caller(&self) -> Caller<'_> {
        match ACTOR.get() {
            Some(actor) => Caller { uid: actor.uid, gid: actor.gid, groups: actor.groups },
            None => Caller { uid: self.identity.uid, gid: self.identity.gid, groups: &self.identity.groups },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abi::{O_CREAT, O_RDONLY, O_WRONLY};
    use crate::{Errno, HostFolder, Mount, OsConfig};

    const SHELL: Actor = Actor { uid: 2000, gid: 2000, groups: &[2000] };
    const ROOT: Actor = Actor { uid: 0, gid: 0, groups: &[] };

    #[test]
    fn another_user_has_its_own_rights() {
        let folder = tempfile::tempdir().unwrap();
        let mut config = OsConfig::default();
        let app = config.identity.uid;
        config.folders.push(("/tools".into(), 0o771, 2000, 2000));
        config.mounts.push(Mount::host("/private", HostFolder::private(folder.path(), app)));
        let os = Os::new(config).unwrap();
        let create = |path: &str| os.open(path, O_WRONLY | O_CREAT, 0o600).and_then(|fd| os.close(fd));

        assert_eq!(create("/tools/a"), Err(Errno::EACCES));
        act_as(Some(SHELL), || create("/tools/a")).unwrap();
        assert_eq!(os.stat("/tools/a").unwrap().uid, 2000);
        assert_eq!(os.open("/tools/a", O_RDONLY, 0).err(), Some(Errno::EACCES));

        create("/private/b").unwrap();
        assert_eq!(act_as(Some(SHELL), || create("/private/c")), Err(Errno::EACCES));
        assert_eq!(act_as(Some(SHELL), || os.open("/private/b", O_RDONLY, 0)).err(), Some(Errno::EACCES));
        act_as(Some(ROOT), || create("/private/c").and_then(|()| create("/tools/d"))).unwrap();
        // The user of the app is back, and a user inside of another one ends with its work.
        assert_eq!(act_as(Some(ROOT), || act_as(None, || create("/tools/e"))), Err(Errno::EACCES));
        create("/private/f").unwrap();
    }
}
