//! What an app asks of a camera: `ACaptureRequest`, and the surfaces for its pictures.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bareapk_native::{Thread, user};
use parking_lot::Mutex;

use super::values::Values;
use super::{Library, WRONG};
use crate::camera::data::{Kind, kind_of};
use crate::guest::window::Window;
use crate::guest::{Answer, Guest};

/// An `ACaptureRequest`.
#[derive(Default)]
pub(super) struct Request {
    pub values: Values,
    pub targets: Mutex<Vec<Arc<Window>>>,
    /// What the app wants to find again in a request that comes back to it.
    pub word: AtomicU64,
}

impl Request {
    pub fn copy(&self) -> Self {
        Self {
            values: Values::new(self.values.data()),
            targets: Mutex::new(self.targets.lock().clone()),
            word: AtomicU64::new(self.word.load(Ordering::Relaxed)),
        }
    }
}

/// An `ACameraOutputTarget`.
pub(super) struct Goal(Arc<Window>);

/// An `ACaptureSessionOutput`. One that is shared can have more surfaces, also later.
pub(super) struct Output {
    windows: Mutex<Vec<Arc<Window>>>,
    pub is_shared: bool,
}

impl Output {
    pub fn has(&self, window: &Arc<Window>) -> bool {
        self.windows.lock().iter().any(|own| Arc::ptr_eq(own, window))
    }
}

/// An `ACaptureSessionOutputContainer`.
pub(super) type Container = Mutex<Vec<Arc<Output>>>;

fn status(is_right: bool) -> Answer {
    Ok(if is_right { 0 } else { WRONG })
}

/// Makes an output for the window of argument 0 and writes its name to the place of argument `out`.
fn output(g: &Guest, t: &mut Thread, out: usize, is_shared: bool) -> Answer {
    let Some(window) = g.window(t.argument(0)) else { return Ok(WRONG) };
    let made = Output { windows: Mutex::new(vec![window]), is_shared };
    status(t.write_address(t.argument(out), g.cameras.outputs.lend(Arc::new(made))).is_ok())
}

/// Gives a shared output one window more or less.
fn change_output(g: &Guest, t: &Thread, change: fn(&mut Vec<Arc<Window>>, Arc<Window>)) -> Answer {
    let (output, window) = (g.cameras.outputs.get(t.argument(0)), g.window(t.argument(1)));
    let Some((output, window)) = output.filter(|output| output.is_shared).zip(window) else {
        return Ok(WRONG);
    };
    change(&mut output.windows.lock(), window);
    Ok(0)
}

/// Adds an output to a container, or takes it out.
fn change_container(g: &Guest, t: &Thread, is_in: bool) -> Answer {
    let (all, output) = (g.cameras.containers.get(t.argument(0)), g.cameras.outputs.get(t.argument(1)));
    let Some((all, output)) = all.zip(output) else { return Ok(WRONG) };
    let mut all = all.lock();
    all.retain(|own| !Arc::ptr_eq(own, &output));
    if is_in {
        all.push(output);
    }
    Ok(0)
}

fn change_target(g: &Guest, t: &Thread, is_in: bool) -> Answer {
    let (request, goal) = (g.cameras.requests.get(t.argument(0)), g.cameras.goals.get(t.argument(1)));
    let Some((request, goal)) = request.zip(goal) else { return Ok(WRONG) };
    let mut all = request.targets.lock();
    all.retain(|own| !Arc::ptr_eq(own, &goal.0));
    if is_in {
        all.push(goal.0.clone());
    }
    Ok(0)
}

/// The request, the number of the value, how many there are, and where. None of them removes the value.
fn set(g: &Guest, t: &Thread, kind: Kind) -> Answer {
    let (tag, count, at) = (t.argument(1) as u32, t.argument(2) as u32, t.argument(3));
    let request = g.cameras.requests.get(t.argument(0)).filter(|_| kind_of(tag) == Some(kind));
    let Some(request) = request else { return Ok(WRONG) };
    if count == 0 {
        request.values.put(tag, None);
        return Ok(0);
    }
    let bytes = (at != 0).then(|| user::read_bytes(at, count as usize * kind.size()).ok()).flatten();
    let is_right = bytes.is_some();
    if is_right {
        request.values.put(tag, bytes);
    }
    status(is_right)
}

pub(super) fn register(library: Library) -> Library {
    // No camera is made of others, so none of them has values of its own.
    let parts = ["getConstEntry", "setEntry"];
    let library = parts.into_iter().fold(library, |library, part| {
        let kinds: &[&str] = if part == "setEntry" {
            &["_u8", "_i32", "_float", "_i64", "_double", "_rational"]
        } else {
            &[""]
        };
        kinds.iter().fold(library, |library, kind| {
            library.function(&format!("ACaptureRequest_{part}_physicalCamera{kind}"), |_, _| Ok(WRONG))
        })
    });
    library.functions(&[
        ("ACaptureSessionOutputContainer_create", |g, t| {
            status(t.write_address(t.argument(0), g.cameras.containers.lend(Arc::default())).is_ok())
        }),
        (
            "ACaptureSessionOutputContainer_free",
            |g, t| Ok(g.cameras.containers.release(t.argument(0)) as u64),
        ),
        ("ACaptureSessionOutputContainer_add", |g, t| change_container(g, t, true)),
        ("ACaptureSessionOutputContainer_remove", |g, t| change_container(g, t, false)),
        ("ACaptureSessionOutput_create", |g, t| output(g, t, 1, false)),
        ("ACaptureSessionSharedOutput_create", |g, t| output(g, t, 1, true)),
        // No camera is made of others.
        ("ACaptureSessionPhysicalOutput_create", |_, _| Ok(WRONG)),
        ("ACaptureSessionOutput_free", |g, t| Ok(g.cameras.outputs.release(t.argument(0)) as u64)),
        ("ACaptureSessionSharedOutput_add", |g, t| change_output(g, t, |all, window| all.push(window))),
        ("ACaptureSessionSharedOutput_remove", |g, t| {
            change_output(g, t, |all, window| all.retain(|own| !Arc::ptr_eq(own, &window)))
        }),
        ("ACameraOutputTarget_create", |g, t| {
            let Some(window) = g.window(t.argument(0)) else { return Ok(WRONG) };
            status(t.write_address(t.argument(1), g.cameras.goals.lend(Arc::new(Goal(window)))).is_ok())
        }),
        ("ACameraOutputTarget_free", |g, t| Ok(g.cameras.goals.release(t.argument(0)) as u64)),
        ("ACaptureRequest_addTarget", |g, t| change_target(g, t, true)),
        ("ACaptureRequest_removeTarget", |g, t| change_target(g, t, false)),
        ("ACaptureRequest_getConstEntry", |g, t| {
            let request = g.cameras.requests.get(t.argument(0));
            Ok(request.map_or(WRONG, |r| r.values.entry(t, t.argument(1) as u32, t.argument(2))))
        }),
        ("ACaptureRequest_getAllTags", |g, t| {
            let request = g.cameras.requests.get(t.argument(0));
            Ok(request.map_or(WRONG, |r| r.values.tags(t, t.argument(1), t.argument(2))))
        }),
        ("ACaptureRequest_setEntry_u8", |g, t| set(g, t, Kind::Byte)),
        ("ACaptureRequest_setEntry_i32", |g, t| set(g, t, Kind::Int)),
        ("ACaptureRequest_setEntry_float", |g, t| set(g, t, Kind::Float)),
        ("ACaptureRequest_setEntry_i64", |g, t| set(g, t, Kind::Long)),
        ("ACaptureRequest_setEntry_double", |g, t| set(g, t, Kind::Double)),
        ("ACaptureRequest_setEntry_rational", |g, t| set(g, t, Kind::Rational)),
        ("ACaptureRequest_setUserContext", |g, t| {
            let request = g.cameras.requests.get(t.argument(0));
            status(request.is_some_and(|request| {
                request.word.store(t.argument(1), Ordering::Relaxed);
                true
            }))
        }),
        ("ACaptureRequest_getUserContext", |g, t| {
            let word = g.cameras.requests.get(t.argument(0)).map(|r| r.word.load(Ordering::Relaxed));
            status(word.is_some_and(|word| t.write_address(t.argument(1), word).is_ok()))
        }),
        ("ACaptureRequest_copy", |g, t| {
            let request = g.cameras.requests.get(t.argument(0));
            Ok(request.map_or(0, |request| g.cameras.requests.lend(Arc::new(request.copy()))))
        }),
        ("ACaptureRequest_free", |g, t| Ok(g.cameras.requests.release(t.argument(0)) as u64)),
    ])
}
