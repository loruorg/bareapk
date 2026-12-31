//! Drag and drop between the windows of the app. The finger that began it does not touch its window any more: it moves the
//! shadow, and the windows below hear where it is.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use bareapk_vm::{Env, Global, Ref, Thrown, Vm};

use super::{Shown, Window, Windows};
use crate::natives::os::looper;
use crate::natives::view::surface::{Layer, layer_of};
use crate::screen;
use crate::services::alarm;

/// `DragEvent.ACTION_*`. The views find out by themselves who is entered and left inside of a window.
const STARTED: i32 = 1;
const LOCATION: i32 = 2;
const DROP: i32 = 3;
const ENDED: i32 = 4;
const EXITED: i32 = 6;
/// `View.DRAG_FLAG_OPAQUE` and `DRAG_FLAG_ACCESSIBILITY_ACTION`.
const FLAG_OPAQUE: i32 = 1 << 9;
const FLAG_NO_FINGER: i32 = 1 << 10;
/// How much of the shadow hides what is below it.
const ALPHA: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// A window that has not answered a drop after this time does not take it.
const PATIENCE: i64 = 5000;

/// What the finger of a drag does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Move,
    Up,
    Cancel,
}

pub(super) struct Drag {
    /// `IBinder` that names it.
    token: Arc<Global>,
    /// `ClipData`, and its `ClipDescription`.
    data: Arc<Global>,
    description: Arc<Global>,
    shadow: Option<Arc<Layer>>,
    /// From the corner of the shadow to the finger.
    grip: (f32, f32),
    /// The finger on the screen.
    at: (f32, f32),
    /// The window that began it, and all that heard of it, as `IWindow`.
    source: Arc<Global>,
    listeners: Vec<Arc<Global>>,
    /// The window below the finger.
    over: Option<Arc<Global>>,
    /// A window has the data and says later whether it takes them.
    dropped: bool,
}

/// What the windows hear about a drag at one moment.
struct News {
    description: Arc<Global>,
    data: Option<Arc<Global>>,
    result: bool,
}

impl News {
    fn tell(&self, env: &Env, window: Ref, action: i32, (x, y): (f32, f32)) -> Result<(), Thrown> {
        const EVENT: &str = "android/view/DragEvent";
        let types = "(IFFFFLjava/lang/Object;Landroid/content/ClipDescription;Landroid/content/ClipData;\
                     Landroid/view/SurfaceControl;Lcom/android/internal/view/IDragAndDropPermissions;Z)\
                     Landroid/view/DragEvent;";
        let data = self.data.as_ref().map_or(Ref::NULL, |data| data.get(env));
        // The window itself knows the local state of its drag.
        let (local, surface, permissions) = (Ref::NULL, Ref::NULL, Ref::NULL);
        let rest = (local, self.description.get(env), data, surface, permissions, self.result);
        let arguments = (action, x, y, 0.0f32, 0.0f32, rest.0, rest.1, rest.2, rest.3, rest.4, rest.5);
        let event: Ref = env.call_static(EVENT, "obtain", types, arguments)?;
        env.call(window, "dispatchDragEvent", "(Landroid/view/DragEvent;)V", (event,))
    }
}

impl Drag {
    fn news(&self) -> News {
        News { description: self.description.clone(), data: None, result: false }
    }

    fn place_shadow(&self) {
        if let Some(shadow) = &self.shadow {
            let mut state = shadow.state.lock();
            (state.x, state.y) = (self.at.0 - self.grip.0, self.at.1 - self.grip.1);
        }
    }

    /// The shadow, above all windows.
    pub fn shown(&self) -> Option<Shown> {
        self.shadow.as_ref().map(|layer| Shown { layer: layer.clone(), dim: 0.0 })
    }
}

impl Windows {
    /// `IWindowSession.performDrag`. Gives the token of the drag, or null when no finger is there that could do it.
    #[allow(clippy::too_many_arguments)] // The interface has them.
    pub(super) fn begin_drag(
        &self,
        env: &Env,
        window: Ref,
        flags: i32,
        shadow: Ref,
        at: (f32, f32),
        grip: (f32, f32),
        data: Ref,
    ) -> Result<Ref, Thrown> {
        let has_finger = flags & FLAG_NO_FINGER != 0 || self.touching.load(Ordering::Relaxed);
        if !has_finger || self.is_dragging() || data.is_null() {
            return Ok(Ref::NULL);
        }
        let shadow = shadow.non_null().map(|shadow| layer_of(env, shadow)).transpose()?;
        if let Some(shadow) = &shadow {
            shadow.set_parent(None);
            shadow.state.lock().alpha = if flags & FLAG_OPAQUE != 0 { 1.0 } else { ALPHA };
        }
        let types = "()Landroid/content/ClipDescription;";
        let description: Ref = env.call(data, "getDescription", types, ())?;
        let token = env.new_object("android/os/Binder", "()V", ())?;
        let all = self.visible(env);
        let kept = |object: Ref| Arc::new(env.global(object));
        let drag = Drag {
            token: kept(token),
            data: kept(data),
            description: kept(description),
            shadow,
            grip,
            at,
            source: kept(window),
            listeners: all.iter().map(|(window, _)| kept(*window)).collect(),
            over: None,
            dropped: false,
        };
        drag.place_shadow();
        let news = drag.news();
        *self.drag.lock() = Some(drag);
        self.changed(env);
        for (window, corner) in all {
            news.tell(env, window, STARTED, inside(at, corner))?;
        }
        Ok(token)
    }

    /// The windows that somebody sees as `IWindow`, with their corners, the highest first.
    fn visible(&self, env: &Env) -> Vec<(Ref, (i32, i32))> {
        let list = self.list.lock();
        let seen = list.iter().rev().filter(|w| w.visible);
        seen.map(|w| (w.object.get(env), (w.frame.0, w.frame.1))).collect()
    }

    /// The window that a finger at this place would touch.
    fn below(&self, env: &Env, (x, y): (f32, f32)) -> Option<(Ref, (i32, i32))> {
        let touched = self.touched(x, y).0?;
        let list = self.list.lock();
        let is_it = |w: &&Window| w.channel.as_ref().is_some_and(|c| Arc::ptr_eq(c, &touched.channel));
        list.iter().find(is_it).map(|w| (w.object.get(env), (touched.left, touched.top)))
    }

    /// If a finger moves something now. Its events are for [`drag_by`](Self::drag_by) then.
    pub fn is_dragging(&self) -> bool {
        self.drag.lock().as_ref().is_some_and(|drag| !drag.dropped)
    }

    /// A finger came to a screen without any, or the last one left it.
    pub fn note_finger(&self, is_down: bool) {
        self.touching.store(is_down, Ordering::Relaxed);
    }

    /// The finger of the drag does something. The windows hear of it on the main thread.
    pub fn drag_by(self: &Arc<Self>, vm: &Vm, step: Step, at: (f32, f32)) {
        let own = self.clone();
        if let Some(main) = looper::main(vm) {
            main.post(move |env| match step {
                Step::Move => own.move_drag(env, at),
                Step::Up => own.drop_drag(env, at),
                Step::Cancel => own.end_drag(env, None, false),
            });
        }
    }

    fn move_drag(&self, env: &Env, at: (f32, f32)) -> Result<(), Thrown> {
        let below = self.below(env, at);
        let (news, left) = {
            let mut own = self.drag.lock();
            let Some(drag) = own.as_mut().filter(|drag| !drag.dropped) else { return Ok(()) };
            drag.at = at;
            drag.place_shadow();
            let same = |old: &Arc<Global>| below.as_ref().is_some_and(|(new, _)| old.get(env) == *new);
            let left = drag.over.take_if(|old| !same(old));
            if drag.over.is_none() {
                drag.over = below.as_ref().map(|(window, _)| Arc::new(env.global(*window)));
            }
            (drag.news(), left)
        };
        let screen = screen::of(env.vm());
        env.blocking(|| screen.show(&self.session));
        if let Some(left) = left {
            news.tell(env, left.get(env), EXITED, (0.0, 0.0))?;
        }
        match below {
            Some((window, corner)) => news.tell(env, window, LOCATION, inside(at, corner)),
            None => Ok(()),
        }
    }

    fn drop_drag(&self, env: &Env, at: (f32, f32)) -> Result<(), Thrown> {
        let Some((window, corner)) = self.below(env, at) else { return self.end_drag(env, None, false) };
        let (mut news, data, token) = {
            let mut own = self.drag.lock();
            let Some(drag) = own.as_mut().filter(|drag| !drag.dropped) else { return Ok(()) };
            (drag.dropped, drag.at) = (true, at);
            (drag.news(), drag.data.clone(), drag.token.clone())
        };
        let types = "(Landroid/content/ClipData;)V";
        let copy = env.new_object("android/content/ClipData", types, (data.get(env),))?;
        news.data = Some(Arc::new(env.global(copy)));
        let Some(windows) = super::windows_of(env.vm()) else { return Ok(()) };
        alarm::after(env, PATIENCE, move |env| windows.end_drag(env, Some(token.get(env)), false));
        news.tell(env, window, DROP, inside(at, corner))
    }

    /// Takes the shadow away and tells all windows how it went. With `token` only that drag ends.
    pub(super) fn end_drag(&self, env: &Env, token: Option<Ref>, result: bool) -> Result<(), Thrown> {
        let is_it = |drag: &mut Drag| token.is_none_or(|token| drag.token.get(env) == token);
        let Some(drag) = self.drag.lock().take_if(is_it) else { return Ok(()) };
        if let Some(shadow) = &drag.shadow {
            shadow.state.lock().visible = false;
        }
        self.changed(env);
        let news = News { result, ..drag.news() };
        let there = self.visible(env);
        for window in &drag.listeners {
            let window = window.get(env);
            let Some((_, corner)) = there.iter().find(|(w, _)| *w == window) else { continue };
            // Who began it hears where nobody took it.
            let is_back = !result && window == drag.source.get(env);
            news.tell(env, window, ENDED, if is_back { inside(drag.at, *corner) } else { (0.0, 0.0) })?;
        }
        Ok(())
    }
}

fn inside((x, y): (f32, f32), (left, top): (i32, i32)) -> (f32, f32) {
    (x - left as f32, y - top as f32)
}
