//! Stands in the place of the browser on a system that has no other programs. The small engine shows what it can, and for the
//! rest the app hears that there is no browser.

use std::sync::Arc;
use std::time::Duration;

pub(crate) use crate::common::error_page;
pub use crate::common::{Loopback, Options, Program, ServiceLoad, Stream};
use crate::cookies::Jar;
use crate::page::{Client, Page};

/// No page opens a window here.
pub(crate) enum Opened {}

/// Keeps the cookies of the app. Everything about a running browser is empty.
pub struct Host {
    cookies: Arc<Jar>,
    options: Options,
}

pub fn installed(
    _: &std::path::Path,
    _: Option<&std::path::Path>,
    _: Option<&std::path::Path>,
) -> Option<Program> {
    None
}

/// There is no browser that somebody could remove.
pub fn hold(_: &std::path::Path) -> Option<std::fs::File> {
    None
}

/// See the engine with a browser.
pub struct StillCursors;

impl Host {
    pub fn new(options: Options, cookies: Arc<Jar>) -> Arc<Self> {
        Arc::new(Self { cookies, options })
    }

    pub(crate) fn page_without_browser(&self) -> String {
        self.options.page_without_browser()
    }

    pub fn program(&self) -> Option<&Program> {
        None
    }

    pub(crate) fn page_for(&self, _: Arc<dyn Client>) -> Option<Arc<dyn Page>> {
        None
    }

    pub fn origins(&self) -> Vec<String> {
        Vec::new()
    }

    pub fn cookies(&self) -> &Arc<Jar> {
        &self.cookies
    }

    pub fn read_cookies(&self) {}

    /// Adds a cookie for an address. False if a browser would refuse it.
    pub fn set_cookie(&self, url: &str, header: &str) -> bool {
        self.cookies.set(url, header)
    }

    /// Removes all cookies, or those that end with the session. True if there were some.
    pub fn clear_cookies(&self, only_of_session: bool) -> bool {
        let had = self.cookies.clear(only_of_session);
        // A profile that cannot be written loses this at the end.
        let _ = self.cookies.save();
        had
    }

    pub fn clear_storage(&self, _: Option<&str>) {}

    pub fn set_service_load(&self, _: Option<ServiceLoad>) {}

    pub fn set_loopback(&self, _: Arc<dyn Loopback>) {}

    pub fn set_debugging(&self, _: bool) {}

    pub fn is_open_to_tools(&self) -> bool {
        false
    }

    pub fn serve_devtools(
        &self,
        _: impl std::io::Read,
        _: impl std::io::Write + Send,
    ) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub fn set_network(&self, _: Option<String>, _: bool) -> Result<(), String> {
        Ok(())
    }

    pub fn set_languages(&self, _: &str) {}

    pub fn set_time_zone(&self, _: Option<String>) {}

    pub fn set_options(&self, _: impl FnOnce(&mut Options)) {}

    pub fn wait_for_pictures(&self, _: Duration) -> bool {
        false
    }

    pub fn is_drawing(&self) -> bool {
        false
    }

    pub fn hold_cursors(&self) -> StillCursors {
        StillCursors
    }

    pub fn pause(&self) {}

    pub fn resume(&self) {}

    pub fn shut_down(&self) {}

    pub fn end(&self) {}
}
