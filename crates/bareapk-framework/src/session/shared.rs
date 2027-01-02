//! What all processes of an app have together.

use std::any::{Any, TypeId};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use bareapk_control::{EngineHost, Event, LogLevel, Need, Network, SessionOptions};
use parking_lot::{Mutex, RwLock};

use super::{Log, Updater};
use crate::app::InstalledApp;
use crate::device::Device;
use crate::processes::Processes;
use crate::screen::Screen;
use crate::trial::Trial;

/// The permissions of the shell that a test has taken for its process.
#[derive(Default)]
pub(crate) enum ShellRights {
    #[default]
    None,
    Some(Vec<String>),
    All,
}

impl ShellRights {
    fn cover(&self, permission: &str) -> bool {
        match self {
            Self::None => false,
            Self::Some(names) => names.iter().any(|name| name == permission),
            Self::All => true,
        }
    }
}

/// The app and its device. Nothing here belongs to a runtime.
pub(crate) struct Shared {
    pub options: SessionOptions,
    pub host: Arc<dyn EngineHost>,
    /// Nothing of the app runs, because somebody has stopped it. The first process belongs to the home screen.
    pub is_stopped: bool,
    pub app: Arc<InstalledApp>,
    /// What tools installed beside the app.
    pub(super) beside: RwLock<Vec<Arc<InstalledApp>>>,
    pub device: Device,
    /// What no process has written by itself has the number of the first one.
    pub log: Log,
    pub(super) shell_rights: RwLock<ShellRights>,
    /// The network of the device now. The options have that of the start.
    network: RwLock<Network>,
    pub processes: Processes,
    /// What all processes show, one above the other.
    pub screen: Arc<Screen>,
    pub(super) updater: OnceLock<Box<dyn Updater>>,
    /// Keeps the browser of a setup until the session ends, also before a page needs it.
    _browser: Option<std::fs::File>,
    /// What the host has heard of already.
    needs: Mutex<HashSet<(Need, Option<String>)>>,
    trial: OnceLock<Trial>,
    states: Mutex<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
}

impl Shared {
    pub(super) fn new(
        options: SessionOptions,
        host: Arc<dyn EngineHost>,
        app: Arc<InstalledApp>,
        beside: Vec<Arc<InstalledApp>>,
        device: Device,
        log: Log,
        is_stopped: bool,
    ) -> Shared {
        Shared {
            network: RwLock::new(options.network.clone()),
            _browser: options.browser.as_deref().and_then(crate::web::hold_browser),
            options,
            host,
            is_stopped,
            app,
            beside: RwLock::new(beside),
            device,
            log,
            shell_rights: RwLock::default(),
            processes: Processes::default(),
            screen: Arc::default(),
            updater: OnceLock::new(),
            needs: Mutex::default(),
            trial: OnceLock::new(),
            states: Mutex::default(),
        }
    }

    /// What a service knows for all processes, as [`extension`](bareapk_vm::Vm::extension) has it for one runtime. It must have no
    /// object of a runtime in it.
    pub fn state<T: Default + Send + Sync + 'static>(&self) -> Arc<T> {
        let mut states = self.states.lock();
        let state = states.entry(TypeId::of::<T>()).or_insert_with(|| Arc::new(T::default())).clone();
        state.downcast().unwrap_or_else(|_| unreachable!("the key is the type"))
    }

    /// Watches the first seconds of the session, which use what earlier ones have left.
    pub fn set_trial(&self, trial: Trial) {
        if let Some(news) = trial.news {
            self.log.write(0, LogLevel::Warn, "BareAPK".into(), news.into());
        }
        // A session has one start.
        let _ = self.trial.set(trial);
    }

    pub fn end_trial(&self, has_crashed: bool) {
        if let Some(trial) = self.trial.get() {
            trial.end(has_crashed);
        }
    }

    pub fn network(&self) -> Network {
        self.network.read().clone()
    }

    pub fn set_network(&self, network: Network) {
        *self.network.write() = network;
    }

    /// The app, followed by the packages beside it.
    pub fn packages(&self) -> Vec<Arc<InstalledApp>> {
        std::iter::once(&self.app).chain(&*self.beside.read()).cloned().collect()
    }

    pub fn package(&self, name: &str) -> Option<Arc<InstalledApp>> {
        if name == self.app.package() {
            return Some(self.app.clone());
        }
        self.beside.read().iter().find(|b| b.package() == name).cloned()
    }

    /// If the process may do something: its packages share a user, and so their permissions.
    pub fn may(&self, permission: &str) -> bool {
        self.shell_rights.read().cover(permission)
            || self.packages().iter().any(|app| app.has_permission(permission))
    }

    /// Tells the host and the log of the app, once for each thing, that the app needs something that is not here. `message` is for
    /// people and says what they can do.
    pub fn needs(&self, what: Need, message: &str) {
        self.needs_from(what, None, message);
    }

    /// The same for another app that the app wants to open.
    pub fn needs_app(&self, package: &str, message: &str) {
        self.needs_from(Need::OtherApp, Some(package.to_owned()), message);
    }

    fn needs_from(&self, what: Need, package: Option<String>, message: &str) {
        if self.needs.lock().insert((what, package.clone())) {
            self.log.write(0, LogLevel::Warn, "BareAPK".into(), message.to_owned());
            self.host.event(Event::Needs { what, package, message: message.to_owned() });
        }
    }

    /// Writes an error of Rust code into the log of the app.
    pub fn log_error(&self, tag: &str, text: &str) {
        self.log.write(0, LogLevel::Error, tag.to_owned(), text.to_owned());
    }
}
