//! Keeps the screen of the host on while the app wants it, for example during a video.

#[cfg(target_os = "macos")]
mod host {
    use objc2_core_foundation::CFString;

    /// `kIOPMAssertionLevelOn`.
    const ON: u32 = 255;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOPMAssertionCreateWithName(kind: &CFString, level: u32, name: &CFString, id: *mut u32) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }

    /// The system keeps the screen on until this is dropped.
    pub struct Hold(u32);

    impl Hold {
        pub fn new() -> Option<Self> {
            let mut id = 0;
            let (kind, name) = (
                CFString::from_static_str("PreventUserIdleDisplaySleep"),
                CFString::from_static_str("BareAPK"),
            );
            // SAFETY: both texts live during the call, and `id` is a valid place for the answer.
            let failed = unsafe { IOPMAssertionCreateWithName(&kind, ON, &name, &mut id) };
            (failed == 0).then_some(Self(id))
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: the number came from the system and is given back once.
            unsafe { IOPMAssertionRelease(self.0) };
        }
    }
}

#[cfg(windows)]
mod host {
    use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, SetThreadExecutionState};

    /// The system keeps the screen on for the thread that made this, until it is dropped there.
    pub struct Hold(());

    impl Hold {
        pub fn new() -> Option<Self> {
            // SAFETY: the function only takes flags.
            let before = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED) };
            (before != 0).then_some(Self(()))
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: as above.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod host {
    use std::process::{Child, Command, Stdio};

    /// A helper of the system that keeps the screen on while it runs. It ends when its input closes, so also when this
    /// process ends in another way.
    pub struct Hold(Child);

    impl Hold {
        /// `None` on a system without the helper. The screen then turns off as the user has set it.
        pub fn new() -> Option<Self> {
            let mut command = Command::new("systemd-inhibit");
            command.args(["--what=idle", "--who=BareAPK", "--why=The app keeps the screen on", "cat"]);
            command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
            command.spawn().ok().map(Self)
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            self.0.stdin.take();
            // A helper that does not end has no effect on the app.
            let _ = self.0.wait();
        }
    }
}

/// The wish of the app. It counts only while the window can be seen.
#[derive(Default)]
pub struct Awake {
    wanted: bool,
    hold: Option<host::Hold>,
}

impl Awake {
    pub fn want(&mut self, on: bool, visible: bool) {
        self.wanted = on;
        self.seen(visible);
    }

    pub fn seen(&mut self, visible: bool) {
        if !(self.wanted && visible) {
            self.hold = None;
        } else if self.hold.is_none() {
            self.hold = host::Hold::new();
        }
    }
}
