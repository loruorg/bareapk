//! The context that a thread uses.

use std::cell::RefCell;
use std::sync::Arc;

use super::constants as egl;
use super::{Context, DISPLAY, Done, Egl, Slot, Surface};
use crate::api::{Args, Function, Stop};
use crate::context::DefaultFramebuffer;

/// What a thread has.
struct Current {
    name: u64,
    slot: Arc<Slot>,
    context: Box<Context>,
    /// Names and objects of the surfaces to draw and to read.
    draw: (u64, Option<Arc<Surface>>),
    read: (u64, Option<Arc<Surface>>),
}

impl Drop for Current {
    /// Gives the context back, also when the thread ends without a word.
    fn drop(&mut self) {
        self.context.attach(None, None);
        self.context.device().flush();
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
    static ERROR: RefCell<i32> = const { RefCell::new(egl::SUCCESS) };
}

/// Why a function of OpenGL did nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stopped {
    /// The thread has no context.
    NoContext,
    /// An address is wrong.
    Fault { argument: usize, needed: usize },
}

/// Whether this thread draws into a surface.
pub(super) fn uses(surface: &Arc<Surface>) -> bool {
    CURRENT.with_borrow(|c| {
        c.as_ref()
            .is_some_and(|c| [&c.draw.1, &c.read.1].into_iter().flatten().any(|s| Arc::ptr_eq(s, surface)))
    })
}

/// Whether this thread draws into a surface now.
pub(super) fn draws_into(surface: &Arc<Surface>) -> bool {
    CURRENT.with_borrow(|c| {
        c.as_ref().and_then(|c| c.draw.1.as_ref()).is_some_and(|own| Arc::ptr_eq(own, surface))
    })
}

fn leave(current: Option<Current>) {
    let Some(mut current) = current else { return };
    let slot = current.slot.clone();
    current.context.attach(None, None);
    let mut state = slot.state.lock();
    if !state.destroyed {
        // An empty context takes the place for a moment, because the thread's one moves out.
        let device = current.context.device().clone();
        let empty = Box::new(Context::new(device, Arc::default(), 20));
        state.idle = Some(std::mem::replace(&mut current.context, empty));
    }
}

impl Egl {
    /// Notes the error of a function of EGL, and returns its result or a default.
    pub fn answer<T: Default>(&self, done: Done<T>) -> T {
        ERROR.with_borrow_mut(|e| match done {
            Ok(v) => {
                *e = egl::SUCCESS;
                v
            }
            Err(error) => {
                *e = error;
                T::default()
            }
        })
    }

    /// `eglGetError`
    pub fn take_error(&self) -> i32 {
        ERROR.with_borrow_mut(|e| std::mem::replace(e, egl::SUCCESS))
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
            leave(CURRENT.take());
            return Ok(());
        }
        self.check(display)?;
        if (draw == 0) != (read == 0) {
            return Err(egl::BAD_MATCH);
        }
        let find = |name: u64| if name == 0 { Ok(None) } else { self.surface(name).map(Some) };
        let (draw_surface, read_surface) = (find(draw)?, find(read)?);
        let slot = self.contexts.lock().get(&context).cloned().ok_or(egl::BAD_CONTEXT)?;
        let same = CURRENT.with_borrow(|c| c.as_ref().is_some_and(|c| c.name == context));
        let as_framebuffer = |s: &Option<Arc<Surface>>| s.clone().map(|s| s as Arc<dyn DefaultFramebuffer>);
        if same {
            CURRENT.with_borrow_mut(|c| {
                if let Some(c) = c {
                    c.context.attach(as_framebuffer(&draw_surface), as_framebuffer(&read_surface));
                    (c.draw, c.read) = ((draw, draw_surface), (read, read_surface));
                }
            });
            return Ok(());
        }
        let Some(mut own) = slot.state.lock().idle.take() else {
            // Another thread has it.
            return Err(egl::BAD_ACCESS);
        };
        leave(CURRENT.take());
        own.attach(as_framebuffer(&draw_surface), as_framebuffer(&read_surface));
        let current = Current {
            name: context,
            slot,
            context: own,
            draw: (draw, draw_surface),
            read: (read, read_surface),
        };
        CURRENT.set(Some(current));
        Ok(())
    }

    pub fn current_context(&self) -> u64 {
        CURRENT.with_borrow(|c| c.as_ref().map_or(0, |c| c.name))
    }

    pub fn current_surface(&self, which: i32) -> Done<u64> {
        CURRENT.with_borrow(|c| {
            let c = c.as_ref();
            match which {
                egl::DRAW => Ok(c.map_or(0, |c| c.draw.0)),
                egl::READ => Ok(c.map_or(0, |c| c.read.0)),
                _ => Err(egl::BAD_PARAMETER),
            }
        })
    }

    pub fn swap_interval(&self, display: u64, interval: i32) -> Done<()> {
        self.check(display)?;
        CURRENT.with_borrow(|c| {
            let c = c.as_ref().ok_or(egl::BAD_CONTEXT)?;
            let surface = c.draw.1.as_ref().ok_or(egl::BAD_SURFACE)?;
            surface.set_interval(interval);
            Ok(())
        })
    }

    pub fn release_thread(&self) {
        leave(CURRENT.take());
        self.take_error();
    }

    /// Works with the context of this thread.
    pub fn with_context<R>(&self, f: impl FnOnce(&mut Context) -> R) -> Option<R> {
        CURRENT.with_borrow_mut(|c| c.as_mut().map(|c| f(&mut c.context)))
    }

    /// Calls a function of OpenGL with the context of this thread.
    pub fn call(&self, f: &Function, args: &Args<'_>) -> Result<u64, Stopped> {
        CURRENT.with_borrow_mut(|c| {
            let c = c.as_mut().ok_or(Stopped::NoContext)?;
            f.call(&mut c.context, args).map_err(|e| match e {
                Stop::Fault { argument, needed } => Stopped::Fault { argument, needed },
                Stop::Error(_) => Stopped::NoContext,
            })
        })
    }
}
