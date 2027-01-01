//! One `HardwareRenderer`: takes over what the app has changed, and draws it.

use std::sync::Arc;

use bareapk_gfx::animation::Endings;
use bareapk_gfx::canvas::{Changes, Node};
use bareapk_gfx::filter::Light;
use bareapk_gfx::geom::IRect;
use bareapk_os::Os;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::{Condvar, Mutex};

use super::super::node::VectorAnimators;
use super::super::places::Shown;
use super::buffers::{Buffers, Scene};
use super::metrics::{Observer, Times};
use super::thread;
use crate::natives::view::clock;
use crate::natives::view::surface::Target;
use crate::natives::view::transaction::apply_waiting;
use crate::sheet::Again;

/// Bits of `HardwareRenderer.SyncAndDrawResult`.
const LOST_SURFACE: i32 = 1 << 1;
const STOPPED: i32 = 1 << 2;
pub(super) const DROPPED: i32 = 1 << 3;

pub(super) struct Window {
    root: Arc<Node>,
    vectors: VectorAnimators,
    state: Mutex<State>,
    /// A frame is done.
    idle: Condvar,
    /// Only the thread that draws holds it for long.
    buffers: Mutex<Buffers>,
    shown: Mutex<Shown>,
}

pub(super) struct State {
    pub target: Option<Arc<Target>>,
    pub light: Light,
    pub opaque: bool,
    pub stopped: bool,
    /// The theme is dark and the app has only a light one.
    pub dark: bool,
    /// The next frame draws everything.
    pub force: bool,
    /// The surface keeps nothing from one frame to the next, as for `lockHardwareCanvas`. Each frame draws everything.
    discards: bool,
    /// Nodes below and above the content.
    pub behind: Vec<Arc<Node>>,
    pub front: Vec<Arc<Node>>,
    pub calls: Calls,
    pub observers: Vec<Arc<Observer>>,
    /// A frame that waits for the thread or is being drawn.
    work: Option<Work>,
    drawing: bool,
    /// The runtime has ended, and with it the thread that draws. A frame on its way may never come.
    is_over: bool,
    /// The time of the last frame, also of one with nothing to draw.
    time: i64,
}

/// Callbacks of Java. Each of them is for one frame.
#[derive(Default)]
pub(super) struct Calls {
    pub draw: Option<Global>,
    pub commit: Vec<Global>,
    pub complete: Option<Global>,
}

struct Work {
    damage: IRect,
    places: Changes,
    endings: Endings,
    animates: bool,
    result: i32,
    calls: Calls,
    times: Times,
}

impl Window {
    pub fn new(root: Arc<Node>, vectors: VectorAnimators, opaque: bool) -> Self {
        let state = State {
            target: None,
            light: Light::default(),
            opaque,
            stopped: false,
            dark: false,
            force: true,
            discards: false,
            behind: Vec::new(),
            front: Vec::new(),
            calls: Calls::default(),
            observers: Vec::new(),
            work: None,
            drawing: false,
            is_over: false,
            time: 0,
        };
        Self {
            root,
            vectors,
            state: Mutex::new(state),
            idle: Condvar::new(),
            buffers: Mutex::default(),
            shown: Mutex::default(),
        }
    }

    pub fn change<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut self.state.lock())
    }

    /// Waits until no frame is on its way.
    pub fn wait(self: &Arc<Self>, env: &Env) {
        if !self.state.lock().drawing {
            return;
        }
        let own = Arc::downgrade(self);
        let wake = move || {
            if let Some(own) = own.upgrade() {
                own.state.lock().is_over = true;
                own.idle.notify_all();
            }
        };
        env.wait_outside(wake, || {
            let mut state = self.state.lock();
            while state.drawing && !state.is_over {
                self.idle.wait(&mut state);
            }
        });
    }

    /// Gives up the pictures and the surface.
    pub fn close(self: &Arc<Self>, env: &Env) {
        self.wait(env);
        self.change(|s| {
            s.target = None;
            s.force = true;
        });
        self.forget_picture();
    }

    /// The window can change from now on without a new picture on the screen.
    fn forget_picture(&self) {
        // The lock is free while the picture is drawn, because that needs the state.
        let picture = self.buffers.lock().take();
        // Nobody shows it any more when this is the only holder.
        if let Some(picture) = picture.filter(|p| Arc::strong_count(p) > 1) {
            picture.settle();
        }
    }

    pub fn set_target(self: &Arc<Self>, env: &Env, target: Option<Arc<Target>>, discards: bool) {
        self.wait(env);
        self.change(|s| {
            s.target = target;
            s.discards = discards;
            s.force = true;
        });
        self.forget_picture();
    }

    /// Takes over the changes of all nodes, or only goes on with animations.
    fn sync(&self, state: &mut State, nanos: i64, take: bool) -> Changes {
        const MILLI: i64 = 1_000_000;
        state.time = nanos;
        let mut endings = Endings::default();
        let moving = {
            let mut vectors = self.vectors.lock();
            vectors.retain(|a| !a.frame(nanos / MILLI, take, &mut endings));
            !vectors.is_empty()
        };
        let nodes: Vec<_> = state.nodes(&self.root);
        let mut all = Changes { endings, animates: moving, ..Changes::default() };
        for node in nodes {
            let changes = match (take, state.dark) {
                (true, false) => node.sync(nanos),
                (true, true) => node.sync_dark(nanos),
                (false, _) => node.sync_animations(nanos),
            };
            all.damage = all.damage.union(&changes.damage);
            all.animates |= changes.animates;
            all.touched |= changes.touched;
            all.endings.0.extend(changes.endings.0);
            all.places.extend(changes.places);
        }
        all
    }

    /// The part of the main thread: after this it can change nodes again. Returns bits for Java.
    pub fn frame(self: &Arc<Self>, env: &Env, nanos: i64, times: Times) -> i32 {
        self.wait(env);
        let thread = thread::of(env);
        let result = {
            let mut state = self.state.lock();
            // This frame moves animations on, too.
            thread.forget_timer(self);
            let mut changes = self.sync(&mut state, nanos, true);
            let result = match (&state.target, state.stopped) {
                (None, _) => LOST_SURFACE | DROPPED,
                // Nothing is drawn, but the callbacks of the frame come: a window that opens waits for them.
                (_, true) => STOPPED | DROPPED,
                _ => 0,
            };
            state.work = Some(Work {
                damage: if state.stopped { state.skip() } else { self.damage(&mut state, &changes) },
                endings: std::mem::take(&mut changes.endings),
                animates: changes.animates,
                places: changes,
                result,
                calls: std::mem::take(&mut state.calls),
                times,
            });
            state.drawing = true;
            result
        };
        thread.draw(self.clone());
        result
    }

    /// The pixels that a frame has to draw.
    fn damage(&self, state: &mut State, changes: &Changes) -> IRect {
        let Some(target) = &state.target else { return IRect::EMPTY };
        let (width, height) = target.size();
        let all = IRect::new(0, 0, width, height);
        let resized = self.buffers.lock().size() != Some((width.max(0) as u32, height.max(0) as u32));
        // Whoever waits for pictures, such as an encoder, gets one for each change, also for one that nobody can see.
        let is_awaited = changes.touched && target.is_off_screen();
        let is_whole = std::mem::take(&mut state.force) || resized || state.discards || is_awaited;
        if is_whole { all } else { changes.pixels(all) }
    }

    /// The part of the drawing thread for a frame that the main thread has prepared.
    pub fn finish_frame(self: &Arc<Self>, env: &Env) -> Result<(), Thrown> {
        let (work, target) = {
            let mut state = self.state.lock();
            (state.work.take(), state.target.clone())
        };
        let Some(mut work) = work else { return Ok(()) };
        let number = target.as_ref().map_or(0, |t| t.next_number());
        let asked = work.calls.draw.take().map(|call| {
            let descriptor = "(IJ)Landroid/graphics/HardwareRenderer$FrameCommitCallback;";
            env.call::<Ref>(call.get(env), "onFrameDraw", descriptor, (work.result, number as i64))
        });
        // A frame is drawn even when a callback has thrown.
        match asked {
            Some(Ok(commit)) => work.calls.commit.extend(commit.non_null().map(|c| env.global(c))),
            Some(Err(thrown)) => _ = env.catch(thrown),
            None => {}
        }
        let shown = self.shown.lock().update(env, &work.places, number);
        env.ignore(shown);
        work.times.drawing(env);
        let drawn = env.blocking(|| self.draw(env.vm().os(), work.damage, &mut work.times));
        if let Some(target) = target.filter(|_| !drawn) {
            // The picture does not come, so nothing can wait for it.
            apply_waiting(env, &target.layer, number);
        }
        self.release();
        if work.animates {
            self.animate_later(env);
        }
        if drawn {
            self.tell_observers(env, &work.times)?;
        }
        // A frame without a change is complete at once. With `false` the window would look for a buffer that comes later.
        let complete = drawn || work.result == 0;
        for call in &work.calls.commit {
            env.call::<()>(call.get(env), "onFrameCommit", "(Z)V", (complete,))?;
        }
        if let Some(call) = &work.calls.complete {
            env.call::<()>(call.get(env), "onFrameComplete", "()V", ())?;
        }
        work.endings.0.iter().for_each(|ended| ended());
        Ok(())
    }

    fn release(&self) {
        self.state.lock().drawing = false;
        self.idle.notify_all();
    }

    /// Draws a frame of animations that the app does not need for.
    pub fn animate(self: &Arc<Self>, env: &Env, nanos: i64) -> Result<(), Thrown> {
        let (damage, changes, number) = {
            let mut state = self.state.lock();
            if state.stopped || state.drawing || state.target.is_none() {
                return Ok(());
            }
            state.drawing = true;
            let changes = self.sync(&mut state, nanos, false);
            let number = state.target.as_ref().map_or(0, |t| t.next_number());
            (self.damage(&mut state, &changes), changes, number)
        };
        let shown = self.shown.lock().update(env, &changes, number);
        env.ignore(shown);
        let mut times = Times::of_animation(env, nanos);
        times.drawing(env);
        let drawn = env.blocking(|| self.draw(env.vm().os(), damage, &mut times));
        self.release();
        if changes.animates {
            self.animate_later(env);
        }
        changes.endings.0.iter().for_each(|ended| ended());
        if drawn { self.tell_observers(env, &times) } else { Ok(()) }
    }

    /// Only a frame with a new picture has times.
    fn tell_observers(&self, env: &Env, times: &Times) -> Result<(), Thrown> {
        let observers = self.state.lock().observers.clone();
        observers.iter().try_for_each(|observer| observer.tell(env, times))
    }

    /// Asks for a frame at the next beat of the screen.
    fn animate_later(self: &Arc<Self>, env: &Env) {
        let before = self.state.lock().time;
        let tick = clock::next_tick(env.vm(), before);
        // When the app draws at the same beat, its picture moves the animations on too, and this one would only cost time.
        thread::of(env).draw_at(self, tick, tick + clock::interval(env.vm()) / 4);
    }

    /// False when nothing had to be drawn.
    fn draw(self: &Arc<Self>, os: &Os, damage: IRect, times: &mut Times) -> bool {
        let (target, scene) = {
            let state = self.state.lock();
            let Some(target) = state.target.clone() else { return false };
            (target, state.scene(&self.root))
        };
        let (width, height) = target.size();
        if damage.is_empty() || width <= 0 || height <= 0 {
            return false;
        }
        let size = (width as u32, height as u32);
        let again = || {
            let own = Arc::downgrade(self);
            let draw = move |pixels: &mut [u8]| {
                let Some(window) = own.upgrade() else { return };
                let scene = window.state.lock().scene(&window.root);
                scene.draw(pixels, size, IRect::new(0, 0, width, height));
            };
            Box::new(draw) as Again
        };
        times.begin_pixels(os);
        target.present_in_place(damage, || {
            let picture = self.buffers.lock().draw(&scene, size, damage, again);
            times.end_pixels(os);
            picture
        });
        times.shown(os);
        true
    }
}

impl State {
    /// Draws nothing now, and everything the next time.
    fn skip(&mut self) -> IRect {
        self.force = true;
        IRect::EMPTY
    }

    fn scene(&self, root: &Arc<Node>) -> Scene {
        Scene { nodes: self.nodes(root), light: self.light, opaque: self.opaque }
    }

    fn nodes(&self, root: &Arc<Node>) -> Vec<Arc<Node>> {
        self.behind.iter().chain([root]).chain(&self.front).cloned().collect()
    }
}
