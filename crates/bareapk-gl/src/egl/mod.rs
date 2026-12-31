//! EGL 1.5: connects OpenGL ES with windows.
//!
//! The device starts with the first context. Before that, an app can ask for configurations without any cost.

mod config;
#[allow(non_upper_case_globals)] // The names are those of EGL.
pub mod constants;
mod current;
mod objects;
mod surface;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

pub use self::config::Config;
use self::constants as egl;
pub use self::current::Stopped;
pub use self::surface::{Frame, Surface, Window};
use crate::context::{Context, Images, Shared};
use crate::device::Device;
use crate::glsl::shelf::Shelf;

/// An error of EGL, such as `EGL_BAD_CONFIG`.
pub type Failure = i32;
pub type Done<T> = Result<T, Failure>;

/// Makes the device, once.
pub type Opener = Box<dyn Fn() -> Option<Arc<dyn Device>> + Send + Sync>;

/// All that apps have names for. A session has one.
pub struct Egl {
    open: Opener,
    device: Mutex<Option<Arc<dyn Device>>>,
    /// How often the display was initialized without an end. Android counts, so one part of an app cannot end the display of
    /// another one.
    users: Mutex<u32>,
    contexts: Mutex<HashMap<u64, Arc<Slot>>>,
    surfaces: Mutex<HashMap<u64, Arc<Surface>>>,
    syncs: Mutex<HashMap<u64, objects::Sync>>,
    images: Arc<Images>,
    shelf: Option<Arc<Shelf>>,
    next: AtomicU64,
}

/// A context and the place where it waits while no thread uses it.
struct Slot {
    config: Option<Config>,
    /// What the app has asked for.
    client_version: i32,
    /// What the app wants to hear when the card starts again.
    reset: i32,
    shared: Arc<Shared>,
    state: Mutex<State>,
}

struct State {
    /// None while a thread has it.
    idle: Option<Box<Context>>,
    destroyed: bool,
}

/// The only display.
pub const DISPLAY: u64 = 1;

impl Egl {
    pub fn new(open: Opener) -> Self {
        Self {
            open,
            device: Mutex::default(),
            users: Mutex::default(),
            contexts: Mutex::default(),
            surfaces: Mutex::default(),
            syncs: Mutex::default(),
            images: Arc::default(),
            shelf: None,
            next: AtomicU64::new(0x1000),
        }
    }

    /// Keeps what is known about the shaders of the app in a file for its next sessions.
    pub fn with_file(self, file: std::path::PathBuf) -> Self {
        Self { shelf: Shelf::new(file).map(Arc::new), ..self }
    }

    fn next(&self) -> u64 {
        self.next.fetch_add(0x10, Ordering::Relaxed)
    }

    /// The device, which starts when it is first asked for.
    pub fn device(&self) -> Done<Arc<dyn Device>> {
        let mut own = self.device.lock();
        if own.is_none() {
            *own = (self.open)();
        }
        own.clone().ok_or(egl::BAD_ALLOC)
    }

    /// The device, if an app has started it.
    pub fn running_device(&self) -> Option<Arc<dyn Device>> {
        self.device.lock().clone()
    }

    /// Gives up memory that comes back with the next frame. The owner calls it when the app has shown nothing for some time.
    pub fn rest(&self) {
        let surfaces: Vec<_> = self.surfaces.lock().values().cloned().collect();
        surfaces.iter().for_each(|s| s.rest());
        let contexts: Vec<_> = self.contexts.lock().values().cloned().collect();
        contexts.iter().for_each(|c| c.shared.rest());
        if let Some(device) = self.running_device() {
            device.rest();
        }
        if let Some(shelf) = &self.shelf {
            shelf.rest();
        }
    }

    /// Gives up the graphics card, too, if nothing is lost with it. This is for an app that has rested for long and that nobody
    /// looks at. A card that works for a window has to stay.
    pub fn leave_card(&self) {
        if let Some(device) = self.running_device() {
            device.leave();
        }
    }

    /// The end of the app. Its threads do not call anything of this any more.
    pub fn finish(&self) {
        if let Some(shelf) = &self.shelf {
            shelf.save();
        }
    }

    pub fn images(&self) -> &Arc<Images> {
        &self.images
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
            // To end a display that has ended is no fault.
            let before = *users;
            *users = before.saturating_sub(1);
            if before != 1 {
                return Ok(());
            }
        }
        // What a thread still uses goes away when the thread leaves it.
        let contexts: Vec<u64> = self.contexts.lock().keys().copied().collect();
        contexts.into_iter().for_each(|c| _ = self.destroy_context(display, c));
        let surfaces: Vec<u64> = self.surfaces.lock().keys().copied().collect();
        surfaces.into_iter().for_each(|s| _ = self.destroy_surface(display, s));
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

    pub fn query_string(&self, display: u64, what: i32) -> Done<&'static str> {
        // Without a display, only the extensions of the client can be asked for.
        if display == 0 && what == egl::EXTENSIONS {
            return Ok(
                "EGL_EXT_client_extensions EGL_KHR_platform_android EGL_KHR_client_get_all_proc_addresses",
            );
        }
        self.check(display)?;
        Ok(match what {
            egl::VENDOR => "BareAPK",
            egl::VERSION => "1.5 BareAPK",
            egl::CLIENT_APIS => "OpenGL_ES",
            egl::EXTENSIONS => EXTENSIONS,
            _ => return Err(egl::BAD_PARAMETER),
        })
    }

    /// `config` is 0 for a context without one.
    pub fn create_context(
        &self,
        display: u64,
        config: i32,
        share: u64,
        attributes: &[(i32, i32)],
    ) -> Done<u64> {
        self.check(display)?;
        let config = if config == 0 { None } else { Some(config::find(config).ok_or(egl::BAD_CONFIG)?) };
        let (mut major, mut minor, mut debug) = (1, 0, false);
        let (mut robust, mut reset) = (false, egl::NO_RESET_NOTIFICATION);
        for (what, value) in attributes {
            match *what {
                egl::CONTEXT_MAJOR_VERSION => major = *value,
                egl::CONTEXT_MINOR_VERSION => minor = *value,
                egl::CONTEXT_OPENGL_DEBUG => debug = *value != 0,
                // The lowest bit means the same.
                egl::CONTEXT_FLAGS_KHR => debug |= value & 1 != 0,
                egl::CONTEXT_OPENGL_ROBUST_ACCESS | egl::CONTEXT_OPENGL_ROBUST_ACCESS_EXT => {
                    robust = *value != 0;
                }
                egl::CONTEXT_OPENGL_RESET_NOTIFICATION_STRATEGY
                | egl::CONTEXT_OPENGL_RESET_NOTIFICATION_STRATEGY_EXT => {
                    if !matches!(*value, egl::NO_RESET_NOTIFICATION | egl::LOSE_CONTEXT_ON_RESET) {
                        return Err(egl::BAD_ATTRIBUTE);
                    }
                    reset = *value;
                }
                egl::CONTEXT_PRIORITY_LEVEL_IMG
                | egl::CONTEXT_OPENGL_NO_ERROR_KHR
                | egl::CONTEXT_OPENGL_FORWARD_COMPATIBLE
                | egl::PROTECTED_CONTENT_EXT => {}
                _ => return Err(egl::BAD_ATTRIBUTE),
            }
        }
        // A version 3 context can do all that the highest one can, as on phones.
        let version = match (major, minor) {
            (1, 0 | 1) => 11,
            (2, 0) => 20,
            (3, 0..=2) => NEWEST,
            _ => return Err(egl::BAD_MATCH),
        };
        let shared = if share == 0 {
            Arc::default()
        } else {
            let contexts = self.contexts.lock();
            let other = contexts.get(&share).ok_or(egl::BAD_CONTEXT)?;
            if other.reset != reset {
                return Err(egl::BAD_MATCH);
            }
            other.shared.clone()
        };
        let mut context = Context::new(self.device()?, shared.clone(), version);
        context.images = self.images.clone();
        context.shelf = self.shelf.clone();
        context.write_messages(debug);
        (context.robust, context.tells_reset) = (robust, reset == egl::LOSE_CONTEXT_ON_RESET);
        let state = State { idle: Some(Box::new(context)), destroyed: false };
        let slot = Slot { config, client_version: major, reset, shared, state: Mutex::new(state) };
        let name = self.next();
        self.contexts.lock().insert(name, Arc::new(slot));
        Ok(name)
    }

    pub fn destroy_context(&self, display: u64, context: u64) -> Done<()> {
        self.check(display)?;
        let slot = self.contexts.lock().remove(&context).ok_or(egl::BAD_CONTEXT)?;
        let mut state = slot.state.lock();
        state.destroyed = true;
        let idle = state.idle.take();
        drop(state);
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
            egl::CONTEXT_PRIORITY_LEVEL_IMG => egl::CONTEXT_PRIORITY_MEDIUM_IMG,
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
        for (what, _) in attributes {
            let known = [
                egl::RENDER_BUFFER,
                egl::GL_COLORSPACE_KHR,
                egl::PROTECTED_CONTENT_EXT,
                egl::FRONT_BUFFER_AUTO_REFRESH_ANDROID,
            ];
            if !known.contains(what) {
                return Err(egl::BAD_ATTRIBUTE);
            }
        }
        // A window has one surface at a time.
        let same =
            |s: &Arc<Surface>| matches!(&s.place, surface::Place::Window(w) if w.number() == window.number());
        if self.surfaces.lock().values().any(same) {
            return Err(egl::BAD_ALLOC);
        }
        window.set_format(config.visual());
        let size = window.size();
        let surface = Surface::new(config, surface::Place::Window(window), size, self.device()?);
        let name = self.next();
        self.surfaces.lock().insert(name, Arc::new(surface));
        Ok(name)
    }

    pub fn create_pbuffer(&self, display: u64, config: i32, attributes: &[(i32, i32)]) -> Done<u64> {
        self.check(display)?;
        let config = config::find(config).ok_or(egl::BAD_CONFIG)?;
        let (mut width, mut height) = (0, 0);
        let mut texture = [egl::NO_TEXTURE; 2];
        for (what, value) in attributes {
            match *what {
                egl::WIDTH => width = *value,
                egl::HEIGHT => height = *value,
                egl::TEXTURE_FORMAT => texture[0] = *value,
                egl::TEXTURE_TARGET => texture[1] = *value,
                egl::LARGEST_PBUFFER
                | egl::MIPMAP_TEXTURE
                | egl::GL_COLORSPACE_KHR
                | egl::PROTECTED_CONTENT_EXT => {}
                _ => return Err(egl::BAD_ATTRIBUTE),
            }
        }
        if width < 0 || height < 0 {
            return Err(egl::BAD_PARAMETER);
        }
        // No configuration can be the picture of a texture.
        if texture != [egl::NO_TEXTURE; 2] {
            return Err(egl::BAD_MATCH);
        }
        let size = (width as u32, height as u32);
        let surface = Surface::new(config, surface::Place::Memory, size, self.device()?);
        let name = self.next();
        self.surfaces.lock().insert(name, Arc::new(surface));
        Ok(name)
    }

    pub fn destroy_surface(&self, display: u64, surface: u64) -> Done<()> {
        self.check(display)?;
        let gone = self.surfaces.lock().remove(&surface).ok_or(egl::BAD_SURFACE)?;
        // A thread that still draws into it goes on until it leaves it.
        if !current::uses(&gone) {
            gone.close();
        }
        Ok(())
    }

    fn surface(&self, surface: u64) -> Done<Arc<Surface>> {
        self.surfaces.lock().get(&surface).cloned().ok_or(egl::BAD_SURFACE)
    }

    /// Whether the display, the configuration and the surface exist. None for those that a function does not have.
    pub fn check_all(&self, display: u64, config: Option<i32>, surface: Option<u64>) -> Done<()> {
        self.check(display)?;
        config.map_or(Ok(()), |c| config::find(c).map(drop).ok_or(egl::BAD_CONFIG))?;
        surface.map_or(Ok(()), |s| self.surface(s).map(drop))
    }

    /// None for what only a surface in memory has, when this is a window. Then the app keeps the number that it had.
    pub fn query_surface(&self, display: u64, surface: u64, what: i32) -> Done<Option<i32>> {
        self.check(display)?;
        let s = self.surface(surface)?;
        let (width, height) = s.size();
        let of_memory = [
            egl::LARGEST_PBUFFER,
            egl::MIPMAP_TEXTURE,
            egl::MIPMAP_LEVEL,
            egl::TEXTURE_FORMAT,
            egl::TEXTURE_TARGET,
        ];
        if matches!(s.place, surface::Place::Window(_)) && of_memory.contains(&what) {
            return Ok(None);
        }
        Ok(Some(match what {
            egl::WIDTH => width as i32,
            egl::HEIGHT => height as i32,
            egl::CONFIG_ID => s.config.id,
            egl::LARGEST_PBUFFER | egl::MIPMAP_TEXTURE | egl::MIPMAP_LEVEL => 0,
            egl::TEXTURE_FORMAT | egl::TEXTURE_TARGET => egl::NO_TEXTURE,
            egl::RENDER_BUFFER => egl::BACK_BUFFER,
            egl::MULTISAMPLE_RESOLVE => egl::MULTISAMPLE_RESOLVE_DEFAULT,
            egl::HORIZONTAL_RESOLUTION | egl::VERTICAL_RESOLUTION | egl::PIXEL_ASPECT_RATIO => -1,
            egl::SWAP_BEHAVIOR => {
                if s.preserves() {
                    egl::BUFFER_PRESERVED
                } else {
                    egl::BUFFER_DESTROYED
                }
            }
            egl::VG_COLORSPACE => egl::VG_COLORSPACE_SRGB,
            egl::VG_ALPHA_FORMAT => egl::VG_ALPHA_FORMAT_NONPRE,
            // Only who is about to draw may ask, because the answer is for the next picture.
            egl::BUFFER_AGE_KHR if !current::draws_into(&s) => return Err(egl::BAD_SURFACE),
            egl::BUFFER_AGE_KHR => s.age(),
            egl::GL_COLORSPACE_KHR => egl::GL_COLORSPACE_LINEAR_KHR,
            egl::TIMESTAMPS_ANDROID | egl::PROTECTED_CONTENT_EXT => 0,
            _ => return Err(egl::BAD_ATTRIBUTE),
        }))
    }

    pub fn surface_attribute(&self, display: u64, surface: u64, what: i32, value: i32) -> Done<()> {
        self.check(display)?;
        let s = self.surface(surface)?;
        match (what, value) {
            (egl::SWAP_BEHAVIOR, egl::BUFFER_PRESERVED) => s.set_preserve(true),
            (egl::SWAP_BEHAVIOR, egl::BUFFER_DESTROYED) => s.set_preserve(false),
            (egl::MIPMAP_LEVEL, _) | (egl::MULTISAMPLE_RESOLVE, egl::MULTISAMPLE_RESOLVE_DEFAULT) => {}
            (egl::TIMESTAMPS_ANDROID | egl::FRONT_BUFFER_AUTO_REFRESH_ANDROID, _) => {}
            (egl::MULTISAMPLE_RESOLVE, egl::MULTISAMPLE_RESOLVE_BOX) => return Err(egl::BAD_MATCH),
            _ => return Err(egl::BAD_ATTRIBUTE),
        }
        Ok(())
    }

    /// `eglSetDamageRegionKHR`: the app changes only a part of the next picture. The whole one is drawn and shown in any case, so
    /// the part has no effect.
    pub fn set_damage(&self, display: u64, surface: u64, count: i32) -> Done<()> {
        self.check(display)?;
        let s = self.surface(surface)?;
        if count < 0 {
            return Err(egl::BAD_PARAMETER);
        }
        if matches!(s.place, surface::Place::Memory) || s.preserves() || !current::draws_into(&s) {
            return Err(egl::BAD_MATCH);
        }
        if s.change_part() { Ok(()) } else { Err(egl::BAD_ACCESS) }
    }

    /// Finishes the frame and shows it.
    pub fn swap_buffers(&self, display: u64, surface: u64) -> Done<()> {
        self.check(display)?;
        let s = self.surface(surface)?;
        if let Some(shelf) = &self.shelf {
            shelf.save_later();
        }
        if s.swap() { Ok(()) } else { Err(egl::BAD_NATIVE_WINDOW) }
    }

    /// The version of the context that the app has asked for, with the lowest number that counts for it.
    pub fn bind_api(&self, api: i32) -> Done<()> {
        if api == egl::OPENGL_ES_API { Ok(()) } else { Err(egl::BAD_PARAMETER) }
    }
}

/// The version of contexts for apps that ask for version 3.
const NEWEST: u32 = 32;

const EXTENSIONS: &str = "EGL_KHR_image EGL_KHR_image_base EGL_KHR_image_pixmap EGL_KHR_gl_texture_2D_image \
    EGL_KHR_gl_texture_cubemap_image \
    EGL_KHR_gl_renderbuffer_image EGL_KHR_fence_sync EGL_KHR_wait_sync EGL_KHR_create_context \
    EGL_KHR_config_attribs EGL_KHR_surfaceless_context EGL_KHR_no_config_context \
    EGL_KHR_swap_buffers_with_damage EGL_KHR_get_all_proc_addresses EGL_EXT_create_context_robustness \
    EGL_EXT_buffer_age EGL_KHR_partial_update EGL_IMG_context_priority EGL_ANDROID_image_native_buffer \
    EGL_ANDROID_get_native_client_buffer EGL_ANDROID_presentation_time EGL_ANDROID_recordable";

#[cfg(test)]
mod tests;
