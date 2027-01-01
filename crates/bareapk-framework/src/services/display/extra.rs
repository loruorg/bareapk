//! Displays that the app has made with `DisplayManager.createVirtualDisplay`. A `Presentation` or a view of another toolkit draws
//! there, and the picture goes to a surface of the app.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use bareapk_control::Display;
use bareapk_vm::{Env, Ref, Thrown, Vm};
use parking_lot::Mutex;

use super::{EVENT_ADDED, EVENT_CHANGED, EVENT_REMOVED, Kind, describe, tell};
use crate::device::State;
use crate::natives::os::binder::is_from_shell;
use crate::natives::view::surface;
use crate::screen::{self, Shown, Wall};
use crate::services::given::{Given, binder_of};
use crate::services::window;
use crate::session::{Session, app_user};

/// `DisplayManager.VIRTUAL_DISPLAY_FLAG_*`.
const PUBLIC: i32 = 1;
const PRESENTATION: i32 = 1 << 1;
const SECURE: i32 = 1 << 2;
const OWN_CONTENT_ONLY: i32 = 1 << 3;
const MIRROR: i32 = 1 << 4;
const TRUSTED: i32 = 1 << 10;
/// `Display.TYPE_VIRTUAL`.
const TYPE_VIRTUAL: i32 = 5;
/// `Display.FLAG_*`.
const SHOWN_SECURE: i32 = 1 << 1;
const SHOWN_PRIVATE: i32 = 1 << 2;
const SHOWN_PRESENTATION: i32 = 1 << 3;
const SHOWN_TRUSTED: i32 = 1 << 7;
const REFRESH_RATE: f32 = 60.0;

struct Extra {
    id: i32,
    /// `IVirtualDisplayCallback`, by which the app names the display.
    callback: Given,
    name: String,
    unique: String,
    flags: i32,
    display: Mutex<Display>,
    has_surface: AtomicBool,
    /// The app can switch it off for a time.
    is_on: AtomicBool,
    wall: Arc<Wall>,
}

impl Extra {
    fn is_lit(&self) -> bool {
        self.has_surface.load(Ordering::Relaxed) && self.is_on.load(Ordering::Relaxed)
    }

    /// Tells the app whether its display shows something.
    fn tell(&self, env: &Env) -> Result<(), Thrown> {
        let name = if self.is_lit() { "onResumed" } else { "onPaused" };
        self.callback.tell(env, |callback| env.call(callback, name, "()V", ()))
    }
}

#[derive(Default)]
pub(super) struct Extras {
    all: Mutex<Vec<Arc<Extra>>>,
    count: AtomicI32,
}

pub(super) fn extras(vm: &Vm) -> Arc<Extras> {
    vm.extension::<Extras>()
}

/// The state of a display of the app. None for the screen and for a display that is gone.
pub(crate) fn state_of(vm: &Vm, session: &Session, id: i32) -> Option<State> {
    let display = *extras(vm).find(id)?.display.lock();
    Some(session.device.state().on(display))
}

/// Puts windows on the displays of the app: each has the number of its display. The lowest comes first.
pub(crate) fn show(vm: &Vm, windows: &[(i32, Shown)]) {
    let all = extras(vm).all.lock().clone();
    for extra in &all {
        let own = windows.iter().filter(|(id, _)| *id == extra.id).map(|(_, shown)| shown.clone());
        extra.wall.set_windows(own.collect());
    }
    screen::of(vm).show_walls();
}

fn new_display(width: i32, height: i32, density: i32) -> Display {
    let at_least_one = |v: i32| v.max(1) as u32;
    Display {
        width: at_least_one(width),
        height: at_least_one(height),
        density: at_least_one(density),
        refresh_rate: REFRESH_RATE,
    }
}

/// Refuses a display that would show what belongs to others.
fn check(env: &Env, session: &Session, flags: i32) -> Result<(), Thrown> {
    const VIDEO: &str = "CAPTURE_VIDEO_OUTPUT";
    const SECURE_VIDEO: &str = "CAPTURE_SECURE_VIDEO_OUTPUT";
    // The shell of a phone may film the screen, but not what wants no pictures.
    let has_shell = |name: &str| name != SECURE_VIDEO && is_from_shell(env);
    let may = |name: &str| session.may(&format!("android.permission.{name}")) || has_shell(name);
    let text = if flags & MIRROR != 0 && !may(VIDEO) && !may(SECURE_VIDEO) {
        "Requires CAPTURE_VIDEO_OUTPUT or CAPTURE_SECURE_VIDEO_OUTPUT permission, or an appropriate MediaProjection token \
         in order to create a screen sharing virtual display."
    } else if flags & SECURE != 0 && !may(SECURE_VIDEO) {
        "Requires CAPTURE_SECURE_VIDEO_OUTPUT or an appropriate MediaProjection token to create a secure virtual display."
    } else if flags & TRUSTED != 0 && !may("ADD_TRUSTED_DISPLAY") {
        "Requires ADD_TRUSTED_DISPLAY permission to create a trusted virtual display."
    } else {
        return Ok(());
    };
    Err(env.throw("java/lang/SecurityException", text))
}

impl Extras {
    fn find(&self, id: i32) -> Option<Arc<Extra>> {
        self.all.lock().iter().find(|e| e.id == id).cloned()
    }

    fn of_callback(&self, env: &Env, callback: Ref) -> Option<Arc<Extra>> {
        let binder = binder_of(env, callback);
        self.all.lock().iter().find(|e| e.callback.has(env, binder)).cloned()
    }

    pub fn ids(&self) -> Vec<i32> {
        self.all.lock().iter().map(|e| e.id).collect()
    }

    pub fn info(&self, env: &Env, session: &Session, id: i32) -> Result<Ref, Thrown> {
        let Some(extra) = self.find(id) else { return Ok(Ref::NULL) };
        let state = session.device.state().on(*extra.display.lock());
        let kind = Kind {
            id,
            kind: TYPE_VIRTUAL,
            flags: extra.flags,
            is_on: extra.is_lit(),
            name: &extra.name,
            unique: &extra.unique,
        };
        let info = describe(env, &state, &kind)?;
        env.set_field(info, "ownerUid", app_user(env) as i32)?;
        crate::java::set_text(env, info, "ownerPackageName", Some(session.app.package()))?;
        Ok(info)
    }

    /// Gives the number of the new display.
    pub fn create(
        &self,
        env: &Env,
        session: &Arc<Session>,
        config: Ref,
        callback: Ref,
    ) -> Result<i32, Thrown> {
        let int = |name: &str| env.call::<i32>(config, name, "()I", ());
        let mut flags = int("getFlags")?;
        if flags & PUBLIC != 0 {
            flags |= MIRROR;
        }
        if flags & OWN_CONTENT_ONLY != 0 {
            flags &= !MIRROR;
        }
        check(env, session, flags)?;
        let name: Ref = env.call(config, "getName", "()Ljava/lang/String;", ())?;
        let name = crate::java::string(env, name)?.unwrap_or_default();
        let id = self.count.fetch_add(1, Ordering::Relaxed) + 1;
        let shown = [
            (PUBLIC, SHOWN_PRIVATE),
            (PRESENTATION, SHOWN_PRESENTATION),
            (SECURE, SHOWN_SECURE),
            (TRUSTED, SHOWN_TRUSTED),
        ];
        // All displays are private, unless they are public.
        let shown =
            shown.iter().filter(|(flag, _)| flags & flag != 0).fold(SHOWN_PRIVATE, |all, (_, s)| all ^ s);
        let wall = if flags & MIRROR != 0 {
            Wall::with_screen(env.vm(), session, flags & SECURE != 0)
        } else {
            Wall::default()
        };
        let extra = Arc::new(Extra {
            id,
            callback: Given::new(env, callback),
            unique: format!("virtual:{},{},{name},{}", session.app.package(), app_user(env), id - 1),
            name,
            flags: shown,
            display: Mutex::new(new_display(int("getWidth")?, int("getHeight")?, int("getDensityDpi")?)),
            has_surface: AtomicBool::new(false),
            is_on: AtomicBool::new(true),
            wall: Arc::new(wall),
        });
        let surface: Ref = env.call(config, "getSurface", "()Landroid/view/Surface;", ())?;
        self.connect(env, &extra, surface)?;
        self.all.lock().push(extra.clone());
        let gone = Arc::downgrade(&extra);
        extra.callback.when_gone(env, move |env| {
            env.ignore(gone.upgrade().map_or(Ok(()), |gone| extras(env.vm()).remove(env, &gone)));
        })?;
        self.renew_walls(env.vm());
        // Nothing may change on the screen for a long time.
        screen::of(env.vm()).show_walls();
        tell(env, id, EVENT_ADDED)?;
        if extra.is_lit() {
            extra.tell(env)?;
        }
        Ok(id)
    }

    /// Lets the picture of a display go to a surface, or nowhere.
    fn connect(&self, env: &Env, extra: &Extra, surface: Ref) -> Result<(), Thrown> {
        let target = surface.non_null().map(|s| surface::target_of(env, s)).transpose()?;
        let size = *extra.display.lock();
        extra.wall.set_size((size.width, size.height));
        extra.wall.set_target(target.as_deref().cloned());
        extra.has_surface.store(target.is_some(), Ordering::Relaxed);
        Ok(())
    }

    fn renew_walls(&self, vm: &Vm) {
        screen::of(vm).set_walls(vm.os().getpid(), self.all.lock().iter().map(|e| e.wall.clone()).collect());
    }

    pub fn release(&self, env: &Env, callback: Ref) -> Result<(), Thrown> {
        let gone = self.of_callback(env, callback);
        gone.map_or(Ok(()), |gone| self.remove(env, &gone))
    }

    fn remove(&self, env: &Env, gone: &Arc<Extra>) -> Result<(), Thrown> {
        self.all.lock().retain(|extra| !Arc::ptr_eq(extra, gone));
        gone.wall.set_target(None);
        self.renew_walls(env.vm());
        // Its windows close when they hear this.
        tell(env, gone.id, EVENT_REMOVED)
    }

    pub fn resize(
        &self,
        env: &Env,
        callback: Ref,
        (width, height, density): (i32, i32, i32),
    ) -> Result<(), Thrown> {
        let Some(extra) = self.of_callback(env, callback) else { return Ok(()) };
        let new = new_display(width, height, density);
        if std::mem::replace(&mut *extra.display.lock(), new) == new {
            return Ok(());
        }
        extra.wall.set_size((new.width, new.height));
        tell(env, extra.id, EVENT_CHANGED)?;
        window::windows(env).display_changed(env, extra.id)
    }

    pub fn set_surface(&self, env: &Env, callback: Ref, surface: Ref) -> Result<(), Thrown> {
        let Some(extra) = self.of_callback(env, callback) else { return Ok(()) };
        let was_lit = extra.is_lit();
        self.connect(env, &extra, surface)?;
        self.light(env, &extra, was_lit)
    }

    pub fn set_on(&self, env: &Env, callback: Ref, on: bool) -> Result<(), Thrown> {
        let Some(extra) = self.of_callback(env, callback) else { return Ok(()) };
        let was_lit = extra.is_lit();
        extra.is_on.store(on, Ordering::Relaxed);
        self.light(env, &extra, was_lit)
    }

    /// Tells the app that its display is on or off now. A new surface gets the present picture.
    fn light(&self, env: &Env, extra: &Extra, was_lit: bool) -> Result<(), Thrown> {
        if extra.is_lit() != was_lit {
            tell(env, extra.id, EVENT_CHANGED)?;
            extra.tell(env)?;
        }
        screen::of(env.vm()).show_walls();
        Ok(())
    }
}
