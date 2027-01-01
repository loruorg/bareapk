//! What a service for accessibility sees of the screen: the list of windows, and the nodes of the views in them. The views
//! themselves answer. Here is only the way to the right window.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use crate::device::Frame;
use crate::java;
use crate::services::given::binder_of;
use crate::services::window::{Seen, windows_of};

/// `AccessibilityWindowInfo.ACTIVE_WINDOW_ID`.
const ACTIVE: i32 = i32::MAX;
/// `AccessibilityWindowInfo.TYPE_APPLICATION`, `TYPE_INPUT_METHOD` and `TYPE_SYSTEM`.
const TYPE_APPLICATION: i32 = 1;
const TYPE_INPUT_METHOD: i32 = 2;
const TYPE_SYSTEM: i32 = 3;
/// `WindowManager.LayoutParams.FIRST_SYSTEM_WINDOW` and `TYPE_INPUT_METHOD`.
const FIRST_SYSTEM: i32 = 2000;
const INPUT_METHOD: i32 = 2011;

/// The way to the views of a window.
struct Views {
    /// Number of the window for services.
    id: i32,
    /// The binder of its `IWindow`. Another process gives a new `IWindow` each time, and always the same binder.
    window: Global,
    /// `IAccessibilityInteractionConnection`.
    views: Arc<Global>,
}

/// What services know of a window.
#[derive(PartialEq, Eq)]
struct Told {
    id: i32,
    frame: Frame,
    focused: bool,
}

#[derive(Default)]
struct State {
    last: i32,
    list: Vec<Views>,
    /// The windows that services heard of last.
    told: Vec<Told>,
}

/// The windows whose views answer services.
#[derive(Default)]
pub(super) struct Known(Mutex<State>);

/// A window on the screen that services know.
struct Shown {
    id: i32,
    seen: Seen,
    views: Arc<Global>,
}

impl Known {
    /// A window tells how to ask its views. Gives its number.
    pub fn add(&self, env: &Env, window: Ref, views: Ref) -> i32 {
        let window = binder_of(env, window);
        let mut state = self.0.lock();
        state.list.retain(|v| v.window.get(env) != window);
        state.last += 1;
        let id = state.last;
        state.list.push(Views { id, window: env.global(window), views: Arc::new(env.global(views)) });
        id
    }

    pub fn remove(&self, env: &Env, window: Ref) {
        let window = binder_of(env, window);
        self.0.lock().list.retain(|v| v.window.get(env) != window);
    }

    /// The windows that a person sees, the highest first.
    fn shown(&self, env: &Env) -> Result<Vec<Shown>, Thrown> {
        let Some(windows) = windows_of(env.vm()) else { return Ok(Vec::new()) };
        let seen: Vec<(Ref, Seen)> =
            windows.seen(env)?.into_iter().map(|s| (binder_of(env, s.window), s)).collect();
        let state = self.0.lock();
        let known = |(binder, seen): (Ref, Seen)| {
            let own = state.list.iter().find(|v| v.window.get(env) == binder)?;
            Some(Shown { id: own.id, views: own.views.clone(), seen })
        };
        Ok(seen.into_iter().filter_map(known).collect())
    }

    /// If the views of every window on the screen can answer.
    pub fn are_open(&self, env: &Env) -> Result<bool, Thrown> {
        let all = windows_of(env.vm()).map(|w| w.seen(env)).transpose()?.unwrap_or_default();
        Ok(self.shown(env)?.len() == all.len())
    }

    /// The way to the views of a window by its number. The active one is that with the focus.
    pub fn views(&self, env: &Env, id: i32) -> Result<Option<Arc<Global>>, Thrown> {
        if id != ACTIVE {
            return Ok(self.0.lock().list.iter().find(|v| v.id == id).map(|v| v.views.clone()));
        }
        let shown = self.shown(env)?;
        let active = shown.iter().find(|s| s.seen.focused).or_else(|| shown.first());
        Ok(active.map(|s| s.views.clone()))
    }

    /// `AccessibilityWindowInfo` of every window, by the numbers of their screens. They ask for their views through the
    /// connection with this number.
    pub fn infos(&self, env: &Env, connection: i32) -> Result<Ref, Thrown> {
        let shown = self.shown(env)?;
        let count = shown.len() as i32;
        let list = java::list(env, (0..count).zip(&shown), |(above, s)| {
            info(env, s, count - above - 1, connection)
        })?;
        let class = "android/view/accessibility/AccessibilityWindowInfo$WindowListSparseArray";
        let out = env.new_object(class, "()V", ())?;
        env.call::<()>(out, "put", "(ILjava/lang/Object;)V", (0, list))?;
        Ok(out)
    }

    pub fn info(&self, env: &Env, id: i32, connection: i32) -> Result<Ref, Thrown> {
        let shown = self.shown(env)?;
        let at = shown.iter().position(|s| s.id == id);
        at.map_or(Ok(Ref::NULL), |at| info(env, &shown[at], (shown.len() - at - 1) as i32, connection))
    }

    /// If the windows are not those that services know. After this they are.
    pub fn have_changed(&self, env: &Env) -> Result<bool, Thrown> {
        let now: Vec<_> = self
            .shown(env)?
            .iter()
            .map(|s| Told { id: s.id, frame: s.seen.frame, focused: s.seen.focused })
            .collect();
        let mut state = self.0.lock();
        let changed = state.told != now;
        state.told = now;
        Ok(changed)
    }
}

fn info(env: &Env, shown: &Shown, layer: i32, connection: i32) -> Result<Ref, Thrown> {
    let class = "android/view/accessibility/AccessibilityWindowInfo";
    let out = env.new_object(class, "()V", ())?;
    let kind: i32 = env.field(shown.seen.params, "type")?;
    let kind = match kind {
        INPUT_METHOD => TYPE_INPUT_METHOD,
        FIRST_SYSTEM.. => TYPE_SYSTEM,
        _ => TYPE_APPLICATION,
    };
    for (name, value) in [
        ("setId", shown.id),
        ("setType", kind),
        ("setLayer", layer),
        ("setDisplayId", 0),
        ("setConnectionId", connection),
    ] {
        env.call::<()>(out, name, "(I)V", (value,))?;
    }
    let region = env.new_object("android/graphics/Region", "(IIII)V", shown.seen.frame)?;
    env.call::<()>(out, "setRegionInScreen", "(Landroid/graphics/Region;)V", (region,))?;
    for name in ["setFocused", "setActive"] {
        env.call::<()>(out, name, "(Z)V", (shown.seen.focused,))?;
    }
    let title: Ref = env.call(shown.seen.params, "getTitle", "()Ljava/lang/CharSequence;", ())?;
    env.call::<()>(out, "setTitle", "(Ljava/lang/CharSequence;)V", (title,))?;
    Ok(out)
}
