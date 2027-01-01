//! Views that follow their place in the window, as `SurfaceView` does.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bareapk_gfx::canvas::{Changes, Node};
use bareapk_gfx::geom::IRect;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

const LISTENER: &str = "android/graphics/RenderNode$PositionUpdateListener";

/// A node with the weak reference to its listener.
struct Watcher {
    node: Arc<Node>,
    listener: Global,
    /// Tells listeners of the same node apart.
    number: u64,
}

static NUMBERS: AtomicU64 = AtomicU64::new(1);

/// The watched nodes of a runtime, by their addresses.
#[derive(Default)]
struct Watchers(Mutex<HashMap<usize, Watcher>>);

fn key(node: &Arc<Node>) -> usize {
    Arc::as_ptr(node) as usize
}

/// `RenderNode.requestPositionUpdates`. Null ends it.
pub(super) fn watch(env: &Env, node: &Arc<Node>, listener: Ref) {
    let watchers = env.vm().extension::<Watchers>();
    node.observe(!listener.is_null());
    let old = if listener.is_null() {
        watchers.0.lock().remove(&key(node))
    } else {
        let number = NUMBERS.fetch_add(1, Ordering::Relaxed);
        let watcher = Watcher { node: node.clone(), listener: env.global(listener), number };
        watchers.0.lock().insert(key(node), watcher)
    };
    drop(old);
}

/// The nodes that a window has shown, with their places and the numbers of the listeners that know them. A new listener hears of
/// the place also when it is the one from before, because a `SurfaceView` has a new surface then.
#[derive(Default)]
pub(super) struct Shown(HashMap<usize, (IRect, u64)>);

impl Shown {
    /// Tells listeners what has changed, with the number that the picture of the frame gets. They run on the thread that
    /// draws.
    pub fn update(&mut self, env: &Env, changes: &Changes, picture: u64) -> Result<(), Thrown> {
        if changes.places.is_empty() && self.0.is_empty() {
            return Ok(());
        }
        let watchers = env.vm().extension::<Watchers>();
        let listener =
            |key: usize| watchers.0.lock().get(&key).map(|w| (w.listener.get(env), w.node.clone()));
        let now: HashMap<usize, (IRect, u64)> = {
            let watchers = watchers.0.lock();
            let number = |key: usize| watchers.get(&key).map_or(0, |w| w.number);
            changes.places.iter().map(|(n, place)| (key(n), (place.round(), number(key(n))))).collect()
        };
        let old = std::mem::replace(&mut self.0, now.clone());
        let mut gone = Vec::new();
        for (key, place) in &now {
            let Some((listener, _)) = listener(*key).filter(|_| old.get(key) != Some(place)) else {
                continue;
            };
            let IRect { left, top, right, bottom } = place.0;
            let arguments = (listener, picture as i64, left, top, right, bottom);
            let wanted: bool = env.call_static(
                LISTENER,
                "callPositionChanged",
                "(Ljava/lang/ref/WeakReference;JIIII)Z",
                arguments,
            )?;
            if !wanted {
                gone.push(*key);
            }
        }
        for key in old.keys().filter(|key| !now.contains_key(key)) {
            let Some((listener, _)) = listener(*key) else { continue };
            let wanted: bool = env.call_static(
                LISTENER,
                "callPositionLost",
                "(Ljava/lang/ref/WeakReference;J)Z",
                (listener, picture as i64),
            )?;
            if !wanted {
                gone.push(*key);
            }
        }
        // The listener was collected.
        for key in gone {
            let watcher = watchers.0.lock().remove(&key);
            if let Some(watcher) = watcher {
                watcher.node.observe(false);
            }
        }
        Ok(())
    }
}
