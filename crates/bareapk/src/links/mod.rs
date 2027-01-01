//! Pages that an app opens in the browser of the computer, and the links that come back from there.
//!
//! A page for signing in ends with a link to the app, such as `org.example.mail:/signed-in?code=5`. The browser asks the system
//! which program opens such links. So a session that has opened a page is in the list of the system until it ends. The system then
//! starts `bareapk open LINK`, which gives the link to the session. An app with schemes that another program of the computer has
//! already does not take them away from it.

mod browser;
mod handler;
mod ticket;
mod wanted;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use bareapk_apk::manifest::attr;
use bareapk_control::{Failure, FailureKind, Intent, LogLevel, LogLine, SessionOptions};

use crate::{Result, Runtime, package};
use handler::Handler;
#[cfg(target_os = "macos")]
pub use handler::run_bundle;
pub(crate) use ticket::Take;
use ticket::Waiter;
use wanted::{Wanted, scheme_of};

/// Folder of the tickets in the data folder.
const FOLDER: &str = "links";

pub(crate) fn folder(data: &Path) -> PathBuf {
    data.join(FOLDER)
}

/// A session that gets links. At the end the ticket goes first, and then the list of the system changes.
struct Waiting {
    waiter: Waiter,
    /// None when the system knows no scheme of this app.
    handler: Option<Handler>,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        // macOS lists a program by its folder, which is in that of the ticket.
        if cfg!(target_os = "macos") {
            self.handler = None;
        }
    }
}

#[derive(Default)]
enum State {
    #[default]
    New,
    Waits(Box<Waiting>),
    /// The app takes no links, or the session is over.
    Done,
}

/// The links between one app and the browser.
pub(crate) struct Links {
    /// None for a session that nobody can find.
    folder: Option<PathBuf>,
    files: Vec<PathBuf>,
    /// The name that somebody gave to the window in place of that of the app.
    title: Option<String>,
    state: Arc<Mutex<State>>,
}

impl Links {
    pub fn new(options: &SessionOptions) -> Self {
        let (folder, files) = (options.links.clone(), options.apks.clone());
        Self { folder, files, title: options.title.clone(), state: Arc::default() }
    }

    /// Opens an address in the program that the host has for it, and waits for links from then on. `take` opens a link in the app,
    /// and `tell` gets what a person should know.
    pub fn open(&self, url: &str, take: Take, tell: impl FnOnce(String) + Send + 'static) {
        let is_page = matches!(scheme_of(url).as_deref(), Some("http" | "https"));
        if !browser::open(url) || !is_page {
            return;
        }
        let Some(folder) = self.folder.clone() else { return };
        let (files, title, state) = (self.files.clone(), self.title.clone(), Arc::clone(&self.state));
        // Programs of the system help with this and take their time. A person needs longer for the page.
        let work = move || {
            let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
            let done = match &mut *state {
                State::New => wait(&folder, &files, title, take).map(|(new, told)| {
                    *state = new;
                    told
                }),
                State::Waits(waiting) => waiting.waiter.renew().map(|()| None).map_err(|e| e.to_string()),
                State::Done => Ok(None),
            };
            if let Some(text) =
                done.unwrap_or_else(|error| Some(format!("no link can come back to the app: {error}")))
            {
                tell(text);
            }
        };
        // Without a thread the page is open and no link comes back.
        let _ = std::thread::Builder::new().name("browser".into()).spawn(work);
    }

    /// No link comes any more.
    pub fn end(&self) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = State::Done;
    }
}

fn wait(
    folder: &Path,
    files: &[PathBuf],
    title: Option<String>,
    take: Take,
) -> Result<(State, Option<String>), String> {
    let manifest = package::manifest(files).map_err(|failure| failure.message)?;
    let wanted = Wanted::of(&manifest);
    if wanted.is_empty() {
        return Ok((State::Done, None));
    }
    let schemes = wanted.schemes.clone();
    let waiter = Waiter::new(folder, wanted, take).map_err(|error| error.to_string())?;
    let (handler, missing) = if schemes.is_empty() {
        (None, None)
    } else {
        let label = || manifest.application.attributes.text(attr::LABEL).map(|label| label.to_string());
        let name = title.or_else(label).filter(|name| !name.trim().is_empty());
        let program = std::env::current_exe().map_err(|error| error.to_string())?;
        match Handler::new(waiter.folder(), &program, &name.unwrap_or(manifest.package), &schemes) {
            Ok((handler, taken)) if taken.is_empty() => (Some(handler), None),
            Ok((handler, taken)) => (Some(handler), Some((taken, "another program has them".to_owned()))),
            Err(error) => (None, Some((schemes, error))),
        }
    };
    let told = missing.map(|(schemes, why)| {
        let list = schemes.join(", ");
        format!("links from the browser with {list} do not reach the app: {why}. `bareapk open LINK` brings one to it")
    });
    Ok((State::Waits(Box::new(Waiting { waiter, handler })), told))
}

/// What a browser sends to an app for a link.
pub(crate) fn intent(link: String) -> Intent {
    Intent {
        action: Some("android.intent.action.VIEW".into()),
        data: Some(link),
        categories: vec!["android.intent.category.BROWSABLE".into()],
        ..Intent::default()
    }
}

/// A text of this module for the log of the app.
pub(crate) fn line(message: String) -> LogLine {
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    LogLine {
        time_ms: now.as_millis() as u64,
        level: LogLevel::Warn,
        tag: "BareAPK".into(),
        message,
        thread: 0,
    }
}

/// Gives a link to the app that waits for it. Of several apps the one gets it that has opened a page last. Only apps with a window
/// wait, because a program that controls an app opens its pages and links itself.
pub fn deliver(runtime: &Runtime, link: &str) -> Result<()> {
    let folder = folder(runtime.data_folder());
    if scheme_of(link).is_none() {
        return Err(Failure::new(FailureKind::InvalidRequest, format!("`{link}` is not a link")));
    }
    handler::before_delivery();
    let token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
    let mut why = "no app that runs has opened a page and takes this link".to_owned();
    for ticket in ticket::all(&folder).iter().filter(|ticket| ticket.wanted.takes(link)) {
        match ticket.post(link, token.clone()) {
            Ok(()) => return Ok(()),
            Err(error) => why = error,
        }
    }
    Err(Failure::new(FailureKind::NotFound, why))
}

/// A session without a window and an app, for a test with the real list of the system. It takes the links of one scheme until it goes.
#[cfg(feature = "test-engine")]
pub struct Stand {
    _waiting: Waiting,
}

#[cfg(feature = "test-engine")]
impl Stand {
    /// `program` is the one that the system starts for a link, and `take` gets each link.
    pub fn new(
        runtime: &Runtime,
        program: &Path,
        scheme: &str,
        take: impl Fn(String) + Send + 'static,
    ) -> Result<Self, String> {
        let (schemes, folder) = (vec![scheme.to_owned()], folder(runtime.data_folder()));
        let wanted = Wanted { schemes: schemes.clone(), hosts: Vec::new() };
        let take = Box::new(move |link, _| {
            take(link);
            Ok(())
        });
        let waiter = Waiter::new(&folder, wanted, take).map_err(|error| error.to_string())?;
        let (handler, taken) = Handler::new(waiter.folder(), program, "BareAPK test", &schemes)?;
        if !taken.is_empty() {
            return Err(format!("another program has the scheme {scheme}"));
        }
        Ok(Self { _waiting: Waiting { waiter, handler: Some(handler) } })
    }
}

#[cfg(test)]
mod tests;
