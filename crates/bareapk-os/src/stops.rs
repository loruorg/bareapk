//! Processes that stand still because of a signal, for example after Control and Z, and what their parent hears of it.

use crate::Os;
use crate::child::Kid;

/// `wait4` comes back for a child that has stopped, too.
pub const WUNTRACED: i32 = 2;
/// `wait4` comes back for a child that goes on after a stop, too.
pub const WCONTINUED: i32 = 8;

/// The status of a child that goes on, as `wait4` gives it.
pub const GOES_ON: i32 = 0xffff;
/// The lower part of the status of a child that has stopped. The signal is above it.
pub const STOPPED: i32 = 0x7f;

/// Whether a process stands still, and the status that its parent has not asked for yet.
#[derive(Debug, Default)]
pub(crate) struct Pause {
    is_still: bool,
    news: Option<i32>,
}

impl Kid {
    /// What `wait4` with these options has to say about a child that has not ended.
    pub fn news(&self, options: i32) -> Option<i32> {
        let wanted = |status: &i32| options & if *status == GOES_ON { WCONTINUED } else { WUNTRACED } != 0;
        self.pause.lock().news.filter(wanted)
    }

    /// The same, when the parent asks for it. It hears the news once, unless it wants to `keep` them.
    pub fn hear_news(&self, keep: bool) -> Option<i32> {
        let mut pause = self.pause.lock();
        if keep { pause.news } else { pause.news.take() }
    }

    pub fn is_still(&self) -> bool {
        self.pause.lock().is_still
    }
}

impl Os {
    /// Tells the parent of this process that it has stopped because of a signal, or with `None` that it goes on. `send_signal`
    /// runs before the parent can see that. It may not ask about the processes.
    pub fn tell_stop(&self, signal: Option<i32>, send_signal: impl FnOnce()) {
        let status = signal.map_or(GOES_ON, |signal| signal << 8 | STOPPED);
        for parent in self.family.all() {
            if let Some(kid) = parent.children.find(self.identity.pid) {
                let mut pause = kid.pause.lock();
                *pause = Pause { is_still: signal.is_some(), news: Some(status) };
                send_signal();
                drop(pause);
                parent.children.tell();
                return;
            }
        }
    }

    /// True when a process of the same session, but of another group, has started one of this group. That is a shell, which
    /// can let the group go on after a stop. Without one, the keys of a terminal do not stop a program.
    pub fn has_shell(&self) -> bool {
        let own = self.own_place();
        self.family.all().iter().any(|parent| {
            let place = parent.own_place();
            place.session == own.session
                && place.group != own.group
                && parent.children.any(|kid| kid.place.lock().group == own.group)
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{Errno, GOES_ON, Os, OsConfig, STOPPED, WCONTINUED, WNOHANG, WNOWAIT, WUNTRACED};

    const SIGTSTP: i32 = 20;

    #[test]
    fn a_parent_hears_once_that_a_child_stops_and_goes_on() {
        let app = Os::new(OsConfig::default()).unwrap();
        let (shell, _shell_end) = app.fork();
        let (command, end) = shell.fork();
        let number = command.getpid();
        let ask = |options| shell.wait_child(-1, WNOHANG | options);
        command.tell_stop(Some(SIGTSTP), || {});
        assert_eq!(ask(0), Ok(None));
        assert_eq!(ask(WCONTINUED), Ok(None));
        let stopped = Ok(Some((number, SIGTSTP << 8 | STOPPED)));
        assert_eq!(ask(WUNTRACED | WNOWAIT), stopped);
        assert_eq!(shell.wait_child(number, WUNTRACED), stopped);
        assert_eq!(ask(WUNTRACED), Ok(None));
        command.tell_stop(None, || {});
        assert_eq!(ask(WUNTRACED), Ok(None));
        assert_eq!(ask(WUNTRACED | WCONTINUED), Ok(Some((number, GOES_ON))));
        // The end counts more than a stop that nobody has asked for.
        command.tell_stop(Some(SIGTSTP), || {});
        end.tell(0);
        assert_eq!(ask(WUNTRACED), Ok(Some((number, 0))));
        assert_eq!(ask(WUNTRACED), Err(Errno::ECHILD));
    }

    #[test]
    fn only_a_shell_can_let_a_program_go_on() {
        let app = Os::new(OsConfig::default()).unwrap();
        let (shell, _shell_end) = app.fork();
        assert!(!shell.has_shell());
        shell.setsid().unwrap();
        let (command, _end) = shell.fork();
        // It is in the group of the shell, and nobody of the session is beside that group.
        assert!(!command.has_shell());
        command.setpgid(0, 0).unwrap();
        assert!(command.has_shell());
        assert!(!shell.has_shell());
    }
}
