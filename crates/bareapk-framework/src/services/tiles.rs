//! Tiles for the quick settings: the system side of `TileService`. `system::home` shows them.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::Component;
use bareapk_vm::{Env, Global, Ref, Service, Thrown};
use parking_lot::Mutex;

use super::bound::{self, Bound};
use super::package::info;
use crate::java;
use crate::session::{Session, session};

pub(crate) const ACTION: &str = "android.service.quicksettings.action.QS_TILE";
const FILE: &str = "tiles.json";
const TILE: &str = "android/service/quicksettings/Tile";

/// A tile that is on the screen.
struct Shown {
    class: String,
    /// The binder by which the service names its tile.
    token: Arc<Global>,
    tile: Arc<Global>,
    /// `IQSTileService`, once the service has answered.
    service: Option<Arc<Global>>,
    bound: Option<Bound>,
}

type Listener = Arc<dyn Fn(&Env) -> Result<(), Thrown> + Send + Sync>;

#[derive(Default)]
struct State {
    /// Classes of tiles that the person has seen before.
    added: Vec<String>,
    shown: Vec<Shown>,
    /// Hears of each change of a tile.
    listener: Option<Listener>,
}

pub(crate) struct Tiles {
    session: Arc<Session>,
    state: Mutex<State>,
    /// `IQSService`.
    host: OnceLock<Global>,
}

/// What a tile shows now.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Face {
    pub class: String,
    pub label: String,
    pub detail: Option<String>,
    /// `Tile.STATE_*`: unavailable, inactive or active.
    pub state: i32,
}

type T = Arc<Tiles>;

#[derive(Default)]
struct Slot(OnceLock<T>);

fn file(session: &Session) -> PathBuf {
    session.options.profile.join(FILE)
}

pub(crate) fn tiles(env: &Env) -> T {
    let make = || {
        let session = session(env);
        let text = std::fs::read(file(&session)).unwrap_or_default();
        let added = serde_json::from_slice(&text).unwrap_or_default();
        let state = Mutex::new(State { added, ..State::default() });
        Arc::new(Tiles { session, state, host: OnceLock::new() })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

impl Tiles {
    /// Shows the tiles of the app: their services start and tell what they look like.
    pub fn open(self: &Arc<Self>, env: &Env, changed: Listener) -> Result<(), Thrown> {
        self.state.lock().listener = Some(changed);
        let components: Vec<Component> = bound::components(&self.session, ACTION).cloned().collect();
        components.iter().try_for_each(|c| self.show(env, c))
    }

    /// The tiles leave the screen.
    pub fn close(&self, env: &Env) -> Result<(), Thrown> {
        let shown = {
            let mut state = self.state.lock();
            state.listener = None;
            std::mem::take(&mut state.shown)
        };
        for mut tile in shown {
            if let Some(service) = &tile.service {
                env.call::<()>(service.get(env), "onStopListening", "()V", ())?;
            }
            tile.bound.take().map_or(Ok(()), |b| b.end(env))?;
        }
        Ok(())
    }

    fn show(self: &Arc<Self>, env: &Env, component: &Component) -> Result<(), Thrown> {
        let class = component.name.clone();
        if self.state.lock().shown.iter().any(|t| t.class == class) {
            return Ok(());
        }
        let info = info::component(env, &self.session.app, component, info::get::META_DATA)?;
        let packages: Ref = env.call(
            bound::application(env)?,
            "getPackageManager",
            "()Landroid/content/pm/PackageManager;",
            (),
        )?;
        let types = "(Landroid/content/pm/PackageManager;)Ljava/lang/CharSequence;";
        let label: Ref = env.call(info, "loadLabel", types, (packages,))?;
        let tile = env.new_object(TILE, "()V", ())?;
        env.call::<()>(tile, "setLabel", "(Ljava/lang/CharSequence;)V", (label,))?;
        let token = env.new_object("android/os/Binder", "()V", ())?;
        let new = Shown {
            class: class.clone(),
            token: Arc::new(env.global(token)),
            tile: Arc::new(env.global(tile)),
            service: None,
            bound: None,
        };
        self.state.lock().shown.push(new);
        let intent = bound::intent_for(env, &self.session, ACTION, &class)?;
        let types = "(Ljava/lang/String;Landroid/os/IBinder;)Landroid/content/Intent;";
        for (name, binder) in [("service", self.host(env)?), ("token", token)] {
            env.call::<Ref>(intent, "putExtra", types, (env.new_string(name)?, binder))?;
        }
        let (own, name) = (self.clone(), class.clone());
        let bound = Bound::new(env, intent, move |env, binder| own.connected(env, &name, binder))?;
        if let Some(tile) = self.state.lock().shown.iter_mut().find(|t| t.class == class) {
            tile.bound = Some(bound);
        }
        Ok(())
    }

    fn connected(&self, env: &Env, class: &str, binder: Ref) -> Result<(), Thrown> {
        const STUB: &str = "android/service/quicksettings/IQSTileService$Stub";
        let types = "(Landroid/os/IBinder;)Landroid/service/quicksettings/IQSTileService;";
        let service: Ref = env.call_static(STUB, "asInterface", types, (binder,))?;
        let is_new = {
            let mut state = self.state.lock();
            let Some(tile) = state.shown.iter_mut().find(|t| t.class == class) else { return Ok(()) };
            tile.service = Some(Arc::new(env.global(service)));
            let is_new = !state.added.iter().any(|c| c == class);
            if is_new {
                state.added.push(class.to_owned());
                // A profile that cannot be written tells the service again at its next start.
                if let Ok(text) = serde_json::to_vec(&state.added) {
                    let _ = std::fs::write(file(&self.session), text);
                }
            }
            is_new
        };
        if is_new {
            env.call::<()>(service, "onTileAdded", "()V", ())?;
        }
        env.call(service, "onStartListening", "()V", ())
    }

    fn tell(&self, env: &Env) -> Result<(), Thrown> {
        let listener = self.state.lock().listener.clone();
        listener.map_or(Ok(()), |l| l(env))
    }

    fn by_token(&self, env: &Env, token: Ref) -> Option<(Arc<Global>, Option<Arc<Global>>)> {
        let state = self.state.lock();
        let found = state.shown.iter().find(|t| t.token.get(env) == token);
        found.map(|t| (t.tile.clone(), t.service.clone()))
    }

    pub fn faces(&self, env: &Env) -> Result<Vec<Face>, Thrown> {
        let all: Vec<_> = self.state.lock().shown.iter().map(|t| (t.class.clone(), t.tile.clone())).collect();
        let mut out = Vec::new();
        for (class, tile) in all {
            let tile = tile.get(env);
            let text =
                |name: &str| java::string(env, env.call(tile, name, "()Ljava/lang/CharSequence;", ())?);
            out.push(Face {
                class,
                label: text("getLabel")?.unwrap_or_default(),
                detail: text("getSubtitle")?,
                state: env.call(tile, "getState", "()I", ())?,
            });
        }
        Ok(out)
    }

    /// A person taps a tile.
    pub fn click(&self, env: &Env, class: &str) -> Result<(), Thrown> {
        let found = {
            let state = self.state.lock();
            state.shown.iter().find(|t| t.class == class).map(|t| (t.token.clone(), t.service.clone()))
        };
        let Some((token, Some(service))) = found else { return Ok(()) };
        env.call(service.get(env), "onClick", "(Landroid/os/IBinder;)V", (token.get(env),))
    }

    fn host(self: &Arc<Self>, env: &Env) -> Result<Ref, Thrown> {
        if let Some(known) = self.host.get() {
            return Ok(known.get(env));
        }
        const INTERFACE: &str = "android/service/quicksettings/IQSService";
        fn no(_: &T, _: &Env) {}
        let class = "com/bareapk/service/tile_host";
        let host = Service::new(class, "android/os/Binder", &[INTERFACE], self.clone())
            .method("getTile", |t: &T, env: &Env, token: Ref| {
                t.by_token(env, token).map_or(Ref::NULL, |(tile, _)| tile.get(env))
            })
            .method("updateQsTile", |t: &T, env: &Env, tile: Ref, token: Ref| {
                let kept = Arc::new(env.global(java::copy(env, tile)?));
                if let Some(own) = t.state.lock().shown.iter_mut().find(|s| s.token.get(env) == token) {
                    own.tile = kept;
                }
                t.tell(env)
            })
            .method("startActivity", |_: &T, env: &Env, _: Ref, pending: Ref| {
                env.call::<()>(pending, "send", "()V", ())
            })
            // There is no lock screen.
            .method("isLocked", |_: &T, _: &Env| false)
            .method("isSecure", |_: &T, _: &Env| false)
            .method("startUnlockAndRun", |t: &T, env: &Env, token: Ref| match t.by_token(env, token) {
                Some((_, Some(service))) => env.call(service.get(env), "onUnlockComplete", "()V", ()),
                _ => Ok(()),
            })
            .method("onStartSuccessful", no)
            .method("onShowDialog", no)
            .method("onDialogHidden", no)
            .method("onStartActivity", no)
            .method("updateStatusIcon", no)
            .build(env)?;
        let host = super::publish(env, host, INTERFACE)?;
        // Only the main thread shows tiles.
        let _ = self.host.set(env.global(host));
        Ok(host)
    }
}
