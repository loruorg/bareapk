//! EGL over a page that draws. Configurations, names and errors are the same as for a device in this program.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use parking_lot::Mutex;

use super::context::Context;
use super::functions::Function;
use super::names;
use super::stream::Page;
use crate::api::{Args, Stop};
use crate::egl::constants as egl;
use crate::egl::wishes::{self, ContextWish};
use crate::egl::{Config, DISPLAY, Done, Stopped, config, given};
use crate::names::Names;

/// A place that shows the pictures of a context.
pub trait Window: Send + Sync {
    fn size(&self) -> (u32, u32);

    /// The number of Android for the format of the pixels.
    fn set_format(&self, visual: i32);

    /// The page has the next picture of a context, with its time in nanoseconds if the app gives one. `paced` asks for a wait
    /// until the window can take one more.
    fn show(&self, frame: Frame, time: Option<i64>, paced: bool);

    /// Tells this window from all others.
    fn number(&self) -> u64;
}

/// A picture that the page has. Nobody here can read its pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Frame {
    /// The number of the context, as [`Page`] has it.
    pub context: u32,
    pub width: u32,
    pub height: u32,
}

/// All that apps have names for. A session has one.
pub struct Egl {
    page: Arc<dyn Page>,
    /// How often the display was initialized without an end.
    users: Mutex<u32>,
    contexts: Mutex<HashMap<u64, Arc<Slot>>>,
    surfaces: Mutex<HashMap<u64, Arc<Surface>>>,
    syncs: Mutex<HashSet<u64>>,
    next: AtomicU32,
    names: Arc<Names>,
}

/// A context and the place where it waits while no thread uses it.
struct Slot {
    number: u32,
    config: Option<Config>,
    client_version: i32,
    state: Mutex<State>,
}

struct State {
    /// None while a thread has it.
    idle: Option<Context>,
    destroyed: bool,
    /// It had a surface before.
    has_viewport: bool,
}

struct Surface {
    config: Config,
    /// None for a surface that nobody sees.
    window: Option<Arc<dyn Window>>,
    state: Mutex<SurfaceState>,
}

struct SurfaceState {
    size: (u32, u32),
    interval: i32,
    time: Option<i64>,
    gone: bool,
}

/// What a thread has.
struct Current {
    name: u64,
    slot: Arc<Slot>,
    context: Option<Context>,
    draw: (u64, Option<Arc<Surface>>),
    read: u64,
}

thread_local! {
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
    static ERROR: RefCell<i32> = const { RefCell::new(egl::SUCCESS) };
}

impl Drop for Current {
    /// Gives the context back, also when the thread ends without a word.
    fn drop(&mut self) {
        let Some(mut context) = self.context.take() else { return };
        // The next thread reaches the page on another way, so nothing may be left on this one.
        context.stream.finish();
        let mut state = self.slot.state.lock();
        if !state.destroyed {
            state.idle = Some(context);
            return;
        }
        drop(state);
        context.end();
    }
}

impl Surface {
    fn size(&self) -> (u32, u32) {
        self.state.lock().size
    }

    /// Takes the size that the window has now.
    fn follow(&self) -> (u32, u32) {
        let mut own = self.state.lock();
        if let Some(window) = &self.window {
            own.size = window.size();
        }
        own.size
    }
}

const EXTENSIONS: &str = "EGL_KHR_create_context EGL_KHR_surfaceless_context EGL_KHR_no_config_context \
    EGL_KHR_get_all_proc_addresses EGL_ANDROID_recordable";

impl Egl {
    pub fn new(page: Arc<dyn Page>) -> Self {
        Self {
            page,
            users: Mutex::default(),
            contexts: Mutex::default(),
            surfaces: Mutex::default(),
            syncs: Mutex::default(),
            next: AtomicU32::new(1),
            names: Arc::default(),
        }
    }

    /// Lets the card say what another one says.
    pub fn with_names(self, names: Arc<Names>) -> Self {
        Self { names, ..self }
    }

    fn next(&self) -> u32 {
        self.next.fetch_add(1, Ordering::Relaxed)
    }

    /// Notes the error of a function of EGL, and returns its result or a default.
    pub fn answer<T: Default>(&self, done: Done<T>) -> T {
        let (error, value) = done.map_or_else(|e| (e, T::default()), |v| (egl::SUCCESS, v));
        ERROR.set(error);
        value
    }

    /// `eglGetError`
    pub fn take_error(&self) -> i32 {
        ERROR.replace(egl::SUCCESS)
    }

    pub fn initialize(&self, display: u64) -> Done<(i32, i32)> {
        if display != DISPLAY {
            return Err(egl::BAD_DISPLAY);
        }
        *self.users.lock() += 1;
        Ok((1, 5))
    }

    pub fn terminate(&self, display: u64) -> Done<()> {
        if display != DISPLAY {
            return Err(egl::BAD_DISPLAY);
        }
        {
            let mut users = self.users.lock();
            let before = *users;
            *users = before.saturating_sub(1);
            if before != 1 {
                return Ok(());
            }
        }
        let contexts: Vec<u64> = self.contexts.lock().keys().copied().collect();
        contexts.into_iter().for_each(|c| _ = self.destroy_context(display, c));
        self.surfaces.lock().clear();
        Ok(())
    }

    fn check(&self, display: u64) -> Done<()> {
        if display != DISPLAY {
            return Err(egl::BAD_DISPLAY);
        }
        if *self.users.lock() > 0 { Ok(()) } else { Err(egl::NOT_INITIALIZED) }
    }

    /// The numbers of all configurations.
    pub fn configs(&self, display: u64) -> Done<Vec<i32>> {
        self.check(display)?;
        Ok(config::all().map(|c| c.id).collect())
    }

    /// `wishes` has names with values, without `EGL_NONE`.
    pub fn choose_config(&self, display: u64, wishes: &[(i32, i32)]) -> Done<Vec<i32>> {
        self.check(display)?;
        let found = config::choose(wishes).ok_or(egl::BAD_ATTRIBUTE)?;
        Ok(found.into_iter().map(|c| c.id).collect())
    }

    pub fn config_attribute(&self, display: u64, config: i32, what: i32) -> Done<i32> {
        self.check(display)?;
        config::find(config).ok_or(egl::BAD_CONFIG)?.get(what).ok_or(egl::BAD_ATTRIBUTE)
    }

    pub fn query_string(&self, display: u64, what: i32) -> Done<String> {
        wishes::text(display, what, &self.names, EXTENSIONS, || self.check(display))
    }

    /// `config` is 0 for a context without one. Contexts cannot share their objects, and version 1 does not exist here.
    pub fn create_context(
        &self,
        display: u64,
        config: i32,
        share: u64,
        attributes: &[(i32, i32)],
    ) -> Done<u64> {
        self.check(display)?;
        let config = if config == 0 { None } else { Some(config::find(config).ok_or(egl::BAD_CONFIG)?) };
        let wish = ContextWish::new(attributes)?;
        if wish.version > self.names.version() {
            return Err(egl::BAD_MATCH);
        }
        let lack = match wish.client_version {
            1 => Some("OpenGL ES 1"),
            _ if share != 0 => Some("two OpenGL contexts with the same textures"),
            _ => None,
        };
        if let Some(lack) = lack {
            self.page.lacks(lack);
            return Err(egl::BAD_MATCH);
        }
        let number = self.next();
        let mut context = Context::new(self.page.clone(), number);
        context.names = self.names.clone();
        let [.., alpha, depth, stencil] = config.map_or([8, 8, 8, 8, 24, 8], |c| c.bits).map(u32::from);
        let samples = config.map_or(0, |c| c.samples as u32);
        if context.ask(names::CREATE, &[3, alpha, depth, stencil, samples]) == 0 {
            return Err(egl::BAD_ALLOC);
        }
        let state = Mutex::new(State { idle: Some(context), destroyed: false, has_viewport: false });
        let slot = Slot { number, config, client_version: wish.client_version, state };
        let name = u64::from(self.next());
        self.contexts.lock().insert(name, Arc::new(slot));
        Ok(name)
    }

    pub fn destroy_context(&self, display: u64, context: u64) -> Done<()> {
        self.check(display)?;
        let slot = self.contexts.lock().remove(&context).ok_or(egl::BAD_CONTEXT)?;
        let idle = {
            let mut state = slot.state.lock();
            state.destroyed = true;
            state.idle.take()
        };
        drop(idle);
        Ok(())
    }

    pub fn query_context(&self, display: u64, context: u64, what: i32) -> Done<i32> {
        self.check(display)?;
        let slot = self.contexts.lock().get(&context).cloned().ok_or(egl::BAD_CONTEXT)?;
        Ok(match what {
            egl::CONFIG_ID => slot.config.map_or(0, |c| c.id),
            egl::CONTEXT_CLIENT_TYPE => egl::OPENGL_ES_API,
            egl::CONTEXT_CLIENT_VERSION => slot.client_version,
            egl::RENDER_BUFFER => egl::BACK_BUFFER,
            _ => return Err(egl::BAD_ATTRIBUTE),
        })
    }

    pub fn create_window_surface(
        &self,
        display: u64,
        config: i32,
        window: Arc<dyn Window>,
        attributes: &[(i32, i32)],
    ) -> Done<u64> {
        self.check(display)?;
        let config = config::find(config).ok_or(egl::BAD_CONFIG)?;
        wishes::check_window(attributes)?;
        // A window has one surface at a time.
        let same = |s: &Arc<Surface>| s.window.as_ref().is_some_and(|w| w.number() == window.number());
        if self.surfaces.lock().values().any(same) {
            return Err(egl::BAD_ALLOC);
        }
        window.set_format(config.visual());
        let size = window.size();
        Ok(self.add_surface(config, Some(window), size))
    }

    pub fn create_pbuffer(&self, display: u64, config: i32, attributes: &[(i32, i32)]) -> Done<u64> {
        self.check(display)?;
        let config = config::find(config).ok_or(egl::BAD_CONFIG)?;
        let size = wishes::pbuffer_size(attributes)?;
        Ok(self.add_surface(config, None, size))
    }

    fn add_surface(&self, config: Config, window: Option<Arc<dyn Window>>, size: (u32, u32)) -> u64 {
        let state = Mutex::new(SurfaceState { size, interval: 1, time: None, gone: false });
        let name = u64::from(self.next());
        self.surfaces.lock().insert(name, Arc::new(Surface { config, window, state }));
        name
    }

    pub fn destroy_surface(&self, display: u64, surface: u64) -> Done<()> {
        self.check(display)?;
        let gone = self.surfaces.lock().remove(&surface).ok_or(egl::BAD_SURFACE)?;
        gone.state.lock().gone = true;
        Ok(())
    }

    fn surface(&self, surface: u64) -> Done<Arc<Surface>> {
        self.surfaces.lock().get(&surface).cloned().ok_or(egl::BAD_SURFACE)
    }

    pub fn query_surface(&self, display: u64, surface: u64, what: i32) -> Done<Option<i32>> {
        self.check(display)?;
        let s = self.surface(surface)?;
        let (width, height) = s.size();
        Ok(Some(match what {
            egl::WIDTH => width as i32,
            egl::HEIGHT => height as i32,
            egl::CONFIG_ID => s.config.id,
            egl::RENDER_BUFFER => egl::BACK_BUFFER,
            egl::SWAP_BEHAVIOR => egl::BUFFER_DESTROYED,
            egl::MULTISAMPLE_RESOLVE => egl::MULTISAMPLE_RESOLVE_DEFAULT,
            egl::HORIZONTAL_RESOLUTION | egl::VERTICAL_RESOLUTION | egl::PIXEL_ASPECT_RATIO => -1,
            _ if s.window.is_some() => return Ok(None),
            egl::LARGEST_PBUFFER | egl::MIPMAP_TEXTURE | egl::MIPMAP_LEVEL => 0,
            egl::TEXTURE_FORMAT | egl::TEXTURE_TARGET => egl::NO_TEXTURE,
            _ => return Err(egl::BAD_ATTRIBUTE),
        }))
    }

    pub fn surface_attribute(&self, display: u64, surface: u64, what: i32, value: i32) -> Done<()> {
        self.check(display)?;
        self.surface(surface)?;
        match (what, value) {
            (egl::SWAP_BEHAVIOR, egl::BUFFER_DESTROYED)
            | (egl::MIPMAP_LEVEL, _)
            | (egl::MULTISAMPLE_RESOLVE, egl::MULTISAMPLE_RESOLVE_DEFAULT) => Ok(()),
            // No configuration here keeps the picture after a frame.
            (egl::SWAP_BEHAVIOR | egl::MULTISAMPLE_RESOLVE, _) => Err(egl::BAD_MATCH),
            _ => Err(egl::BAD_ATTRIBUTE),
        }
    }

    pub fn swap_interval(&self, display: u64, interval: i32) -> Done<()> {
        self.check(display)?;
        CURRENT.with_borrow(|c| {
            let c = c.as_ref().ok_or(egl::BAD_CONTEXT)?;
            let surface = c.draw.1.as_ref().ok_or(egl::BAD_SURFACE)?;
            surface.state.lock().interval = interval.clamp(0, 1);
            Ok(())
        })
    }

    /// Gives a context to this thread, or takes the one that it has.
    pub fn make_current(&self, display: u64, draw: u64, read: u64, context: u64) -> Done<()> {
        if display != DISPLAY {
            return Err(egl::BAD_DISPLAY);
        }
        if context == 0 {
            if draw != 0 || read != 0 {
                return Err(egl::BAD_MATCH);
            }
            drop(CURRENT.take());
            return Ok(());
        }
        self.check(display)?;
        // The picture of a page is the one to draw and the one to read.
        if draw != read {
            return Err(egl::BAD_MATCH);
        }
        let surface = if draw == 0 { None } else { Some(self.surface(draw)?) };
        let slot = self.contexts.lock().get(&context).cloned().ok_or(egl::BAD_CONTEXT)?;
        let same = CURRENT.with_borrow(|c| c.as_ref().is_some_and(|c| c.name == context));
        if !same {
            let Some(own) = slot.state.lock().idle.take() else {
                // Another thread has it.
                return Err(egl::BAD_ACCESS);
            };
            drop(CURRENT.take());
            let current = Current { name: context, slot, context: Some(own), draw: (0, None), read: 0 };
            CURRENT.set(Some(current));
        }
        CURRENT.with_borrow_mut(|c| {
            let Some(c) = c else { return };
            if let Some(surface) = &surface
                && let Some(context) = &mut c.context
            {
                let (width, height) = surface.follow();
                context.tell(names::SIZE, &[width, height]);
                // The first surface sets the viewport to its size.
                if !std::mem::replace(&mut c.slot.state.lock().has_viewport, true) {
                    context.set_view(width, height);
                }
            }
            (c.draw, c.read) = ((draw, surface), read);
        });
        Ok(())
    }

    pub fn release_thread(&self) {
        drop(CURRENT.take());
        self.take_error();
    }

    pub fn current_context(&self) -> u64 {
        CURRENT.with_borrow(|c| c.as_ref().map_or(0, |c| c.name))
    }

    pub fn current_surface(&self, which: i32) -> Done<u64> {
        CURRENT.with_borrow(|c| {
            let c = c.as_ref();
            match which {
                egl::DRAW => Ok(c.map_or(0, |c| c.draw.0)),
                egl::READ => Ok(c.map_or(0, |c| c.read)),
                _ => Err(egl::BAD_PARAMETER),
            }
        })
    }

    /// `eglPresentationTimeANDROID`, for the pictures from now on.
    pub fn set_time(&self, display: u64, surface: u64, time: i64) -> Done<()> {
        self.check(display)?;
        self.surface(surface)?.state.lock().time = given(time);
        Ok(())
    }

    /// Finishes the frame and shows it.
    pub fn swap_buffers(&self, display: u64, surface: u64) -> Done<()> {
        self.check(display)?;
        let s = self.surface(surface)?;
        let Some(window) = &s.window else { return Ok(()) };
        let ((width, height), next) = (s.size(), s.follow());
        let shown = CURRENT.with_borrow_mut(|c| {
            let c = c.as_mut().filter(|c| c.draw.0 == surface).ok_or(egl::BAD_SURFACE)?;
            let context = c.context.as_mut().ok_or(egl::BAD_CONTEXT)?;
            context.end_frame(next);
            if context.stream.is_lost { Err(egl::CONTEXT_LOST) } else { Ok(c.slot.number) }
        });
        let frame = Frame { context: shown?, width, height };
        let (paced, time) = {
            let state = s.state.lock();
            (state.interval > 0, state.time)
        };
        window.show(frame, time, paced);
        Ok(())
    }

    /// Waits until the page has done all calls of this thread.
    pub fn finish_calls(&self) {
        self.with_context(|c| c.stream.finish());
    }

    /// `attributes` are those of the app, and `unknown` is the error for another kind. All calls are done before this returns,
    /// so nobody waits for the object later.
    pub fn create_sync(&self, display: u64, kind: i32, attributes: &[(i32, i32)], unknown: i32) -> Done<u64> {
        self.check(display)?;
        if kind != egl::SYNC_FENCE {
            return Err(unknown);
        }
        if !attributes.is_empty() {
            return Err(egl::BAD_ATTRIBUTE);
        }
        self.with_context(|c| c.stream.finish()).ok_or(egl::BAD_MATCH)?;
        let name = u64::from(self.next());
        self.syncs.lock().insert(name);
        Ok(name)
    }

    pub fn destroy_sync(&self, display: u64, sync: u64) -> Done<()> {
        self.check(display)?;
        if self.syncs.lock().remove(&sync) { Ok(()) } else { Err(egl::BAD_PARAMETER) }
    }

    fn check_sync(&self, display: u64, sync: u64) -> Done<()> {
        self.check(display)?;
        if self.syncs.lock().contains(&sync) { Ok(()) } else { Err(egl::BAD_PARAMETER) }
    }

    pub fn wait_on_card(&self, display: u64, sync: u64, flags: i32) -> Done<()> {
        self.check_sync(display, sync)?;
        if flags == 0 { Ok(()) } else { Err(egl::BAD_PARAMETER) }
    }

    pub fn wait_sync(&self, display: u64, sync: u64, _nanos: u64) -> Done<i32> {
        self.check_sync(display, sync).map(|()| egl::CONDITION_SATISFIED)
    }

    pub fn sync_attribute(&self, display: u64, sync: u64, what: i32) -> Done<i32> {
        self.check_sync(display, sync)?;
        Ok(match what {
            egl::SYNC_TYPE => egl::SYNC_FENCE,
            egl::SYNC_CONDITION => egl::SYNC_PRIOR_COMMANDS_COMPLETE,
            egl::SYNC_STATUS => egl::SIGNALED,
            _ => return Err(egl::BAD_ATTRIBUTE),
        })
    }

    /// Pictures of one context cannot go to another one.
    pub fn create_image(&self, display: u64, _context: u64, _target: i32, _buffer: u64) -> Done<u64> {
        self.check(display)?;
        Err(egl::BAD_PARAMETER)
    }

    pub fn destroy_image(&self, display: u64, _image: u64) -> Done<()> {
        self.check(display)?;
        Err(egl::BAD_PARAMETER)
    }

    /// Works with the context of this thread.
    pub fn with_context<R>(&self, f: impl FnOnce(&mut Context) -> R) -> Option<R> {
        CURRENT.with_borrow_mut(|c| c.as_mut().and_then(|c| c.context.as_mut()).map(f))
    }

    /// Calls a function of OpenGL with the context of this thread.
    pub fn call(&self, f: &'static Function, args: &Args<'_>) -> Result<u64, Stopped> {
        let done = self.with_context(|c| c.call(f, args)).ok_or(Stopped::NoContext)?;
        done.map_err(|e| match e {
            Stop::Fault { argument, needed } => Stopped::Fault { argument, needed },
            Stop::Error(_) => Stopped::NoContext,
        })
    }

    /// OpenGL ES is the only interface for pictures.
    pub fn bind_api(&self, api: i32) -> Done<()> {
        if api == egl::OPENGL_ES_API { Ok(()) } else { Err(egl::BAD_PARAMETER) }
    }
}
