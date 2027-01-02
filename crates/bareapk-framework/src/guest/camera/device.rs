//! An open camera of machine code: `ACameraDevice` with its `ACameraCaptureSession`. A thread of its own takes the pictures and calls
//! the functions of the app, one after the other.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::thread::ThreadId;
use std::time::Duration;

use bareapk_native::{Argument, Loan, Thread, user};
use bareapk_vm::Env;
use parking_lot::{Condvar, Mutex};

use super::requests::{Output, Request};
use super::values::Values;
use super::{DENIED, GONE, Library, NO_MEMORY, NO_SERVICE, NOT_SHARED, OVER, WRONG, on_main};
use crate::camera;
use crate::camera::data::Data;
use crate::camera::of_phone::{FRAME, Lens};
use crate::camera::request::{Automatic, default_request, result, zoom};
use crate::camera::view::View;
use crate::camera::work::{NO_FRAME, Work};
use crate::guest::worker::Busy;
use crate::guest::{Answer, Guest, addresses, text};
use crate::natives::view::surface::Target;
use crate::services::camera::{Owner, freed, taken};
use crate::session;

const PERMISSION: &str = "android.permission.CAMERA";
/// `ERROR_CAMERA_DEVICE` for `onError`.
const BROKEN: u64 = 4;
/// The places of the functions in `ACameraCaptureSession_captureCallbacks`. The first one is the word of the app.
const STARTED: usize = 1;
const COMPLETED: usize = 3;
const FAILED: usize = 4;
const ENDED: usize = 5;
const ABORTED: usize = 6;
/// The same in `ACameraCaptureSession_stateCallbacks`.
const CLOSED: usize = 1;
const READY: usize = 2;
const ACTIVE: usize = 3;

/// Which form the functions for pictures have.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Form {
    /// They hear also the number of each picture.
    has_number: bool,
    /// They hear also of the cameras that one is made of.
    has_parts: bool,
}

/// Functions of the app that hear of pictures.
#[derive(Clone, Copy, Default)]
struct Calls {
    at: [u64; 8],
    form: Form,
}

/// An `ACameraCaptureSession`.
pub(super) struct Session {
    device: Weak<Device>,
    /// What the app knows it by.
    name: OnceLock<u64>,
    calls: [u64; 4],
    outputs: Vec<Arc<Output>>,
    /// The word and the function for surfaces that are ready.
    prepared: Mutex<[u64; 2]>,
}

/// Pictures that the app has asked for together.
struct Sequence {
    session: Arc<Session>,
    id: i32,
    calls: Calls,
}

#[derive(Clone)]
struct Shot {
    sequence: Arc<Sequence>,
    /// The app gets it back with each picture.
    request: Arc<Request>,
    data: Arc<Data>,
    targets: Vec<Target>,
    /// No picture of its sequence comes after it.
    is_last: bool,
}

/// What the app hears beside the pictures.
enum News {
    /// A sequence that came again and again has ended, with the number of its last picture.
    Ended(Arc<Sequence>, i64),
    /// A picture that nobody takes any more.
    Dropped(Box<Shot>, i64),
    Prepared(Arc<Session>, u64),
    /// Somebody else has the camera.
    Gone,
}

enum Turn {
    News(News),
    Closed(Arc<Session>),
    Shot(Box<Shot>, i64),
    /// There is nothing to do any more.
    Rest,
}

#[derive(Default)]
struct State {
    work: Work<Shot>,
    news: VecDeque<News>,
    session: Option<Arc<Session>>,
    /// Sessions that are closed. Pictures that the app has asked for once still come.
    closing: Vec<Arc<Session>>,
    sequences: i32,
    is_gone: bool,
    /// The app has closed it. The thread says the rest and ends.
    is_ending: bool,
    /// The app is over. Nobody hears anything any more.
    is_over: bool,
    /// Its thread begins or works.
    is_running: bool,
    thread: Option<ThreadId>,
}

/// An `ACameraDevice`.
pub(super) struct Device {
    lens: Lens,
    own: Weak<Device>,
    name: AtomicU64,
    /// Its number as the app knows it.
    id: Loan,
    /// The word, `onDisconnected` and `onError`.
    calls: [u64; 3],
    state: Mutex<State>,
    changed: Condvar,
    busy: Busy,
}

impl State {
    fn end_repeating(&mut self) {
        let sequence = self.work.repeating().first().map(|shot| shot.sequence.clone());
        let last = self.work.stop_repeating();
        self.news.extend(sequence.map(|sequence| News::Ended(sequence, last)));
    }

    fn drop_waiting(&mut self) {
        // Each of them has a number, as if it had been taken.
        while !self.work.queue.is_empty() {
            let Some((shot, number)) = self.work.take() else { break };
            self.news.push_back(News::Dropped(Box::new(shot), number));
        }
    }

    fn end_session(&mut self) {
        if let Some(session) = self.session.take() {
            self.end_repeating();
            self.closing.push(session);
        }
    }

    /// What comes next. None when there is nothing to do.
    fn next(&mut self) -> Option<Turn> {
        if let Some(news) = self.news.pop_front() {
            return Some(Turn::News(news));
        }
        let waits = |session: &Arc<Session>| {
            self.work.queue.iter().any(|shot| Arc::ptr_eq(&shot.sequence.session, session))
        };
        if let Some(at) = self.closing.iter().position(|session| !waits(session)) {
            return Some(Turn::Closed(self.closing.remove(at)));
        }
        self.work.take().map(|(shot, number)| Turn::Shot(Box::new(shot), number))
    }
}

impl Session {
    fn name(&self) -> u64 {
        self.name.get().copied().unwrap_or(0)
    }
}

impl Device {
    /// Waits for what comes next. None when the camera is closed and everything is said.
    fn next(&self, was_busy: bool) -> Option<Turn> {
        let mut state = self.state.lock();
        loop {
            if state.is_over {
                return None;
            }
            if let Some(turn) = state.next() {
                return Some(turn);
            }
            if was_busy {
                return Some(Turn::Rest);
            }
            if state.is_ending {
                return None;
            }
            self.changed.wait(&mut state);
        }
    }

    fn change<R>(&self, change: impl FnOnce(&mut State) -> R) -> R {
        let result = change(&mut self.state.lock());
        self.changed.notify_all();
        result
    }

    /// Calls a function of the app, if it has given one. None when the thread must end.
    fn call(&self, t: &mut Thread, function: u64, arguments: &[Argument]) -> Option<()> {
        if function == 0 { Some(()) } else { self.busy.call(t, function, arguments).map(drop) }
    }

    fn tell_session(&self, t: &mut Thread, session: &Session, function: usize) -> Option<()> {
        self.call(t, session.calls[function], &[session.calls[0].into(), session.name().into()])
    }

    /// All pictures of a sequence are done, or none came.
    fn end_sequence(&self, t: &mut Thread, sequence: &Sequence, last: i64) -> Option<()> {
        let Sequence { session, id, calls } = sequence;
        let about = [calls.at[0].into(), session.name().into(), Argument::Word(*id as u64)];
        if last == NO_FRAME {
            return self.call(t, calls.at[ABORTED], &about);
        }
        self.call(t, calls.at[ENDED], &[&about[..], &[Argument::Long(last as u64)]].concat())
    }

    fn hear(&self, g: &Guest, t: &mut Thread, news: News) -> Option<()> {
        match news {
            News::Ended(sequence, last) => self.end_sequence(t, &sequence, last),
            News::Dropped(shot, number) => {
                let (calls, session) = (&shot.sequence.calls, &shot.sequence.session);
                // `ACameraCaptureFailure`: the number, `CAPTURE_FAILURE_REASON_FLUSHED`, the sequence, and no image. Behind it no
                // camera that this one is made of.
                let mut failure = vec![0; 32];
                failure[..8].copy_from_slice(&number.to_le_bytes());
                failure[12..16].copy_from_slice(&shot.sequence.id.to_le_bytes());
                let failure = t.lend(failure).ok()?;
                let request = g.cameras.requests.lend(shot.request.clone());
                let about = [calls.at[0], session.name(), request, failure.address()].map(Argument::Word);
                let heard = self.call(t, calls.at[FAILED], &about);
                g.cameras.requests.release(request);
                heard?;
                if shot.is_last { self.end_sequence(t, &shot.sequence, number) } else { Some(()) }
            }
            News::Prepared(session, window) => {
                let [word, function] = *session.prepared.lock();
                self.call(t, function, &[word, window, session.name()].map(Argument::Word))
            }
            News::Gone => {
                let about = [self.calls[0], self.name.load(Ordering::Relaxed)].map(Argument::Word);
                self.call(t, self.calls[1], &about)
            }
        }
    }

    /// Takes a picture and tells the app of it.
    fn take(
        &self,
        g: &Guest,
        t: &mut Thread,
        (shot, number, time): (&Shot, i64, i64),
        auto: &mut Automatic,
        view: &mut View,
    ) -> Option<()> {
        let Sequence { session, calls, .. } = &*shot.sequence;
        let request = g.cameras.requests.lend(shot.request.clone());
        let about = [calls.at[0], session.name(), request].map(Argument::Word);
        let mut started = vec![about[0], about[1], about[2], Argument::Long(time as u64)];
        started.extend(calls.form.has_number.then_some(Argument::Long(number as u64)));
        let mut heard = self.call(t, calls.at[STARTED], &started);
        let turned = shot.data.get::<i32>("jpeg.orientation").unwrap_or_default();
        for target in &shot.targets {
            view.show(&self.lens, target, turned, zoom(&self.lens, &shot.data), time);
        }
        let values = g.cameras.values.lend(Values::new(result(&shot.data, auto, time)).into());
        let mut completed = vec![about[0], about[1], about[2], Argument::Word(values)];
        // None, and where their names and values would be.
        completed.extend([Argument::Word(0); 3].into_iter().filter(|_| calls.form.has_parts));
        heard = heard.and_then(|()| self.call(t, calls.at[COMPLETED], &completed));
        g.cameras.values.release(values);
        g.cameras.requests.release(request);
        heard?;
        if shot.is_last { self.end_sequence(t, &shot.sequence, number) } else { Some(()) }
    }

    /// Works until the camera is closed. None when the app is over.
    fn run(&self, g: &Weak<Guest>, t: &mut Thread, view: Option<View>) -> Option<()> {
        let os = t.os().clone();
        let phone = session::of(&*g.upgrade()?.vm()?)?;
        let Some(mut view) = view else {
            let about = [self.calls[0], self.name.load(Ordering::Relaxed), BROKEN].map(Argument::Word);
            return self.call(t, self.calls[2], &about);
        };
        let mut auto = Automatic::default();
        let mut begin = 0;
        // The session whose pictures come now.
        let mut active: Option<Arc<Session>> = None;
        while let Some(turn) = self.next(active.is_some()) {
            let g = g.upgrade()?;
            match turn {
                Turn::News(news) => self.hear(&g, t, news)?,
                Turn::Rest => {
                    if let Some(session) = active.take() {
                        self.tell_session(t, &session, READY)?;
                    }
                }
                Turn::Closed(session) => {
                    if active.as_ref().is_some_and(|active| Arc::ptr_eq(active, &session)) {
                        active = None;
                        self.tell_session(t, &session, READY)?;
                    }
                    self.tell_session(t, &session, CLOSED)?;
                    g.cameras.sessions.remove(session.name());
                }
                Turn::Shot(shot, number) => {
                    let session = &shot.sequence.session;
                    if !active.as_ref().is_some_and(|active| Arc::ptr_eq(active, session)) {
                        if let Some(before) = active.replace(session.clone()) {
                            self.tell_session(t, &before, READY)?;
                        }
                        self.tell_session(t, session, ACTIVE)?;
                    }
                    // One picture after the other, at the rate of the camera.
                    let wait = begin + FRAME - os.monotonic_nanos();
                    if wait > 0 {
                        std::thread::sleep(Duration::from_nanos(wait as u64));
                    }
                    begin = os.monotonic_nanos();
                    view.look(&phone, self.lens.number, begin);
                    self.take(&g, t, (&*shot, number, begin), &mut auto, &mut view)?;
                }
            }
        }
        Some(())
    }

    /// The app closes the camera. It hears the rest before this comes back, unless it closes the camera in one of its own functions.
    fn end(&self) {
        let mut state = self.state.lock();
        state.end_session();
        state.drop_waiting();
        state.is_ending = true;
        self.changed.notify_all();
        while state.is_running && state.thread != Some(std::thread::current().id()) {
            self.changed.wait(&mut state);
        }
    }

    fn owner(&self) -> Weak<dyn Owner> {
        self.own.clone()
    }
}

impl Owner for Device {
    fn take_away(&self, _: &Env) {
        self.change(|state| {
            state.work.queue.clear();
            state.work.stop_repeating();
            state.is_gone = true;
            state.news.push_back(News::Gone);
        });
    }

    fn close(&self) {
        self.busy.close();
        self.change(|state| state.is_over = true);
    }
}

fn open(g: &Guest, t: &mut Thread) -> Answer {
    let (callbacks, out) = (t.argument(2), t.argument(3));
    let (Some(vm), Some(id), Ok(calls)) = (g.vm(), text(t.argument(1)), addresses::<3>(t, callbacks)) else {
        return Ok(WRONG);
    };
    let Some(phone) = session::of(&vm) else { return Ok(NO_SERVICE) };
    let Some(lens) = camera::lens(&phone, &id) else { return Ok(WRONG) };
    if !phone.may(PERMISSION) {
        return Ok(DENIED);
    }
    let Ok(id) = t.process().lend_text(&id) else { return Ok(NO_MEMORY) };
    let view = View::of_camera(&phone, lens.number);
    let device = Arc::new_cyclic(|own| Device {
        lens,
        own: own.clone(),
        name: AtomicU64::new(0),
        id,
        calls,
        state: Mutex::default(),
        changed: Condvar::new(),
        busy: Busy::default(),
    });
    let name = g.cameras.devices.lend(device.clone());
    device.name.store(name, Ordering::Relaxed);
    let (own, guest) = (device.clone(), g.me.clone());
    device.state.lock().is_running = true;
    let has_started = g.worker(t, "C2N-dev-looper", move |t| {
        own.state.lock().thread = Some(std::thread::current().id());
        own.run(&guest, t, view);
        own.change(|state| state.is_running = false);
    });
    if !has_started || t.write_address(out, name).is_err() {
        device.state.lock().is_running &= has_started;
        g.cameras.devices.remove(name);
        device.end();
        return Ok(if has_started { WRONG } else { NO_SERVICE });
    }
    on_main(&vm, move |env| taken(env, &device.lens, device.owner()));
    Ok(0)
}

fn close(g: &Guest, t: &mut Thread) -> Answer {
    let Some(device) = g.cameras.devices.remove(t.argument(0)) else { return Ok(WRONG) };
    device.end();
    if let Some(vm) = g.vm() {
        on_main(&vm, move |env| freed(env, &device.lens, &device.owner()));
    }
    Ok(0)
}

fn create_request(g: &Guest, t: &mut Thread, out: usize) -> Answer {
    let (device, template) = (g.cameras.devices.get(t.argument(0)), t.argument(1) as i32);
    let Some(device) = device.filter(|_| (1..=6).contains(&template)) else { return Ok(WRONG) };
    let request =
        Request { values: Values::new(default_request(&device.lens, template)), ..Request::default() };
    let name = g.cameras.requests.lend(Arc::new(request));
    Ok(if t.write_address(t.argument(out), name).is_ok() { 0 } else { WRONG })
}

/// The arguments are the device, the outputs, the functions of the app at `calls`, and the place for the session behind them.
fn create_session(g: &Guest, t: &mut Thread, calls: usize) -> Answer {
    let (device, outputs) = (g.cameras.devices.get(t.argument(0)), g.cameras.containers.get(t.argument(1)));
    let functions = t.argument(calls);
    let functions = (functions != 0).then(|| addresses::<4>(t, functions).ok()).flatten();
    let (Some((device, outputs)), Some(functions)) = (device.zip(outputs), functions) else {
        return Ok(WRONG);
    };
    let session = Arc::new(Session {
        device: Arc::downgrade(&device),
        name: OnceLock::new(),
        calls: functions,
        outputs: outputs.lock().clone(),
        prepared: Mutex::default(),
    });
    let name = g.cameras.sessions.lend(session.clone());
    let _ = session.name.set(name);
    let is_there = device.change(|state| {
        state.end_session();
        if !state.is_gone {
            state.session = Some(session);
        }
        !state.is_gone
    });
    if !is_there {
        g.cameras.sessions.remove(name);
        return Ok(GONE);
    }
    Ok(if t.write_address(t.argument(calls + 1), name).is_ok() { 0 } else { WRONG })
}

/// The session of the first argument with its camera, if it is the one of the camera now.
fn of_session(g: &Guest, t: &Thread) -> Result<(Arc<Session>, Arc<Device>), u64> {
    let session = g.cameras.sessions.get(t.argument(0)).ok_or(WRONG)?;
    let device = session.device.upgrade().ok_or(GONE)?;
    {
        let state = device.state.lock();
        if state.is_gone {
            return Err(GONE);
        }
        if !state.session.as_ref().is_some_and(|own| Arc::ptr_eq(own, &session)) {
            return Err(OVER);
        }
    }
    Ok((session, device))
}

/// The session, the functions, how many requests, where they are, and the place for the number of the sequence.
fn submit(g: &Guest, t: &Thread, form: Form, again: bool) -> Result<u64, u64> {
    let (session, device) = of_session(g, t)?;
    let (functions, count, list, out) = (t.argument(1), t.argument(2) as i32, t.argument(3), t.argument(4));
    if count < 1 || list == 0 {
        return Err(WRONG);
    }
    let at = if functions == 0 { [0; 8] } else { addresses(t, functions).map_err(|_| WRONG)? };
    let mut all = Vec::new();
    for place in 0..count as u64 {
        let name = t.read_address(list + place * t.abi().word()).map_err(|_| WRONG)?;
        let request = g.cameras.requests.get(name).ok_or(WRONG)?.copy();
        let targets = request.targets.lock().clone();
        let is_known = |window| session.outputs.iter().any(|output| output.has(window));
        if targets.is_empty() || !targets.iter().all(is_known) {
            return Err(WRONG);
        }
        let targets: Vec<Target> = targets.iter().map(|window| window.target.clone()).collect();
        all.push((Arc::new(request.values.data()), Arc::new(request), targets));
    }
    let id = device.change(|state| {
        let id = state.sequences;
        state.sequences += 1;
        let sequence = Arc::new(Sequence { session, id, calls: Calls { at, form } });
        let most = all.len() - 1;
        let shots = all.into_iter().enumerate().map(|(place, (data, request, targets))| Shot {
            sequence: sequence.clone(),
            request,
            data,
            targets,
            is_last: !again && place == most,
        });
        if again {
            let shots = shots.collect();
            state.end_repeating();
            state.work.repeat(shots);
        } else {
            state.work.add(shots);
        }
        id
    });
    if out != 0 {
        user::write(out, id).map_err(|_| WRONG)?;
    }
    Ok(0)
}

/// Does something with the session of the first argument.
fn with_session(g: &Guest, t: &Thread, work: impl FnOnce(&Arc<Session>, &Device) -> u64) -> Answer {
    Ok(of_session(g, t).map_or_else(|error| error, |(session, device)| work(&session, &device)))
}

fn close_session(g: &Guest, t: &mut Thread) -> Answer {
    // One that is closed already stays as it is.
    with_session(g, t, |_, device| {
        device.change(State::end_session);
        0
    })
}

fn prepare(g: &Guest, t: &mut Thread) -> Answer {
    let name = t.argument(1);
    let Some(window) = g.window(name) else { return Ok(WRONG) };
    with_session(g, t, |session, device| {
        if !session.outputs.iter().any(|output| output.has(&window)) {
            return WRONG;
        }
        // Memory for pictures is there when they come.
        device.change(|state| state.news.push_back(News::Prepared(session.clone(), name)));
        0
    })
}

pub(super) fn register(library: Library) -> Library {
    let forms = [
        ("", Form::default()),
        ("V2", Form { has_number: true, has_parts: false }),
        ("_logical", Form { has_number: false, has_parts: true }),
        ("_logicalV2", Form { has_number: true, has_parts: true }),
    ];
    let library = forms.into_iter().fold(library, |library, (kind, form)| {
        let (middle, end) = if form.has_parts { ("logicalCamera_", &kind[8..]) } else { ("", kind) };
        let library = library
            .function(&format!("ACameraCaptureSession_{middle}capture{end}"), move |g, t| {
                Ok(submit(g, t, form, false).unwrap_or_else(|error| error))
            });
        library.function(&format!("ACameraCaptureSession_{middle}setRepeatingRequest{end}"), move |g, t| {
            Ok(submit(g, t, form, true).unwrap_or_else(|error| error))
        })
    });
    library.functions(&[
        ("ACameraManager_openCamera", open),
        ("ACameraDevice_close", close),
        ("ACameraDevice_getId", |g, t| {
            Ok(g.cameras.devices.get(t.argument(0)).map_or(0, |device| device.id.address()))
        }),
        ("ACameraDevice_createCaptureRequest", |g, t| create_request(g, t, 2)),
        ("ACameraDevice_createCaptureRequest_withPhysicalIds", |g, t| create_request(g, t, 3)),
        ("ACameraDevice_createCaptureSession", |g, t| create_session(g, t, 2)),
        ("ACameraDevice_createCaptureSessionWithSessionParameters", |g, t| create_session(g, t, 3)),
        ("ACameraDevice_isSessionConfigurationSupported", |_, _| Ok(0)),
        ("ACameraCaptureSession_close", close_session),
        ("ACameraCaptureSession_getDevice", |g, t| {
            with_session(g, t, |_, device| {
                let name = device.name.load(Ordering::Relaxed);
                if t.write_address(t.argument(1), name).is_ok() { 0 } else { WRONG }
            })
        }),
        ("ACameraCaptureSession_stopRepeating", |g, t| {
            with_session(g, t, |_, device| {
                device.change(State::end_repeating);
                0
            })
        }),
        ("ACameraCaptureSession_abortCaptures", |g, t| {
            with_session(g, t, |_, device| {
                device.change(|state| {
                    state.end_repeating();
                    state.drop_waiting();
                });
                0
            })
        }),
        ("ACameraCaptureSession_updateSharedOutput", |g, t| {
            let Some(output) = g.cameras.outputs.get(t.argument(1)) else { return Ok(WRONG) };
            // The session has the output itself, so it knows its new surfaces already.
            with_session(g, t, |_, _| if output.is_shared { 0 } else { NOT_SHARED })
        }),
        ("ACameraCaptureSession_setWindowPreparedCallback", |g, t| {
            with_session(g, t, |session, _| {
                *session.prepared.lock() = [t.argument(1), t.argument(2)];
                0
            })
        }),
        ("ACameraCaptureSession_prepareWindow", prepare),
    ])
}
