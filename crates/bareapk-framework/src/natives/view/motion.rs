//! `MotionEvent`: fingers and pointers, with the samples between two frames.

use bareapk_vm::{Env, NativeCode, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::super::os::parcel;
use crate::raw::Words;

/// Numbers of axes, as `MotionEvent.AXIS_*`.
pub(crate) mod axis {
    pub const X: usize = 0;
    pub const Y: usize = 1;
    pub const PRESSURE: usize = 2;
    pub const SIZE: usize = 3;
    pub const TOUCH_MAJOR: usize = 4;
    pub const TOUCH_MINOR: usize = 5;
    pub const TOOL_MAJOR: usize = 6;
    pub const TOOL_MINOR: usize = 7;
    pub const ORIENTATION: usize = 8;
    pub const VSCROLL: usize = 9;
    pub const HSCROLL: usize = 10;
    pub const SCROLL: usize = 26;
    pub const RELATIVE_X: usize = 27;
    pub const RELATIVE_Y: usize = 28;
    pub const COUNT: usize = 64;
}

const NAMES: [&str; 29] = [
    "X",
    "Y",
    "PRESSURE",
    "SIZE",
    "TOUCH_MAJOR",
    "TOUCH_MINOR",
    "TOOL_MAJOR",
    "TOOL_MINOR",
    "ORIENTATION",
    "VSCROLL",
    "HSCROLL",
    "Z",
    "RX",
    "RY",
    "RZ",
    "HAT_X",
    "HAT_Y",
    "LTRIGGER",
    "RTRIGGER",
    "THROTTLE",
    "RUDDER",
    "WHEEL",
    "GAS",
    "BRAKE",
    "DISTANCE",
    "TILT",
    "SCROLL",
    "RELATIVE_X",
    "RELATIVE_Y",
];

const ACTION_MASK: i32 = 0xff;
const MOVE: i32 = 2;
const HOVER_MOVE: i32 = 7;
/// `AMOTION_EVENT_ACTION_*` that a touch has.
const TOUCH_ACTIONS: [i32; 7] = [0, 1, 2, 3, 4, 5, 6];
const SOURCE_CLASS_POINTER: i32 = 0x2;
/// `getHistorical...` calls this for the present sample.
pub(crate) const CURRENT: i32 = i32::MIN;

/// Values of the axes of one pointer. Axes that are zero take no place.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Coords(Vec<(u8, f32)>);

impl Coords {
    pub fn at(x: f32, y: f32, pressure: f32) -> Self {
        let mut out = Self::default();
        out.set(axis::X, x);
        out.set(axis::Y, y);
        out.set(axis::PRESSURE, pressure);
        out.set(axis::SIZE, if pressure > 0.0 { 0.05 } else { 0.0 });
        out
    }

    pub fn get(&self, axis: usize) -> f32 {
        self.0.iter().find(|(a, _)| usize::from(*a) == axis).map_or(0.0, |(_, v)| *v)
    }

    pub fn set(&mut self, axis: usize, value: f32) {
        match self.0.iter_mut().find(|(a, _)| usize::from(*a) == axis) {
            Some((_, old)) => *old = value,
            None if value != 0.0 && axis < axis::COUNT => self.0.push((axis as u8, value)),
            None => {}
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pointer {
    pub id: i32,
    /// 1 finger, 2 stylus, 3 mouse.
    pub tool: i32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Sample {
    /// Nanoseconds of the monotonic clock.
    pub time: i64,
    pub coords: Vec<Coords>,
}

/// A 3x3 matrix, row by row.
type Matrix = [f32; 9];

const IDENTITY: Matrix = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Motion {
    pub id: i32,
    pub device: i32,
    pub source: i32,
    pub display: i32,
    pub action: i32,
    pub action_button: i32,
    pub flags: i32,
    pub edge_flags: i32,
    pub meta: i32,
    pub buttons: i32,
    pub classification: i32,
    /// From the screen to the view.
    pub transform: Matrix,
    pub precision: (f32, f32),
    pub cursor: (f32, f32),
    pub down_time: i64,
    pub pointers: Vec<Pointer>,
    /// Oldest first. The last one is the present.
    pub samples: Vec<Sample>,
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            id: 0,
            device: 0,
            source: 0,
            display: 0,
            action: 0,
            action_button: 0,
            flags: 0,
            edge_flags: 0,
            meta: 0,
            buttons: 0,
            classification: 0,
            transform: IDENTITY,
            precision: (1.0, 1.0),
            cursor: (f32::NAN, f32::NAN),
            down_time: 0,
            pointers: Vec::new(),
            samples: Vec::new(),
        }
    }
}

fn map(m: &Matrix, x: f32, y: f32) -> (f32, f32) {
    let w = m[6] * x + m[7] * y + m[8];
    let w = if w == 0.0 { 1.0 } else { w };
    ((m[0] * x + m[1] * y + m[2]) / w, (m[3] * x + m[4] * y + m[5]) / w)
}

fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|n| (0..3).map(|k| a[n / 3 * 3 + k] * b[k * 3 + n % 3]).sum())
}

impl Motion {
    fn offset(&self) -> (f32, f32) {
        (self.transform[2], self.transform[5])
    }

    fn sample(&self, history: i32) -> Option<&Sample> {
        if history == CURRENT {
            self.samples.last()
        } else {
            self.samples.get(usize::try_from(history).ok()?)
        }
    }

    /// The value of an axis for the view, or for the screen with `raw`.
    pub fn axis(&self, axis: usize, pointer: usize, history: i32, raw: bool) -> Option<f32> {
        let coords = self.sample(history)?.coords.get(pointer)?;
        let is_pointer = self.source & SOURCE_CLASS_POINTER != 0;
        if raw || !is_pointer && matches!(axis, axis::X | axis::Y) {
            return Some(coords.get(axis));
        }
        let m = &self.transform;
        Some(match axis {
            axis::X => map(m, coords.get(axis::X), coords.get(axis::Y)).0,
            axis::Y => map(m, coords.get(axis::X), coords.get(axis::Y)).1,
            axis::RELATIVE_X => m[0] * coords.get(axis::RELATIVE_X) + m[1] * coords.get(axis::RELATIVE_Y),
            axis::RELATIVE_Y => m[3] * coords.get(axis::RELATIVE_X) + m[4] * coords.get(axis::RELATIVE_Y),
            axis::ORIENTATION => turn(m, coords.get(axis::ORIENTATION)),
            other => coords.get(other),
        })
    }

    /// The same event for a window whose top left corner is at a place of the screen.
    pub fn for_window(mut self, (left, top): (i32, i32)) -> Self {
        for sample in &mut self.samples {
            for coords in &mut sample.coords {
                let (x, y) = map(&self.transform, coords.get(axis::X), coords.get(axis::Y));
                coords.set(axis::X, x);
                coords.set(axis::Y, y);
            }
        }
        self.transform = IDENTITY;
        (self.transform[2], self.transform[5]) = (-left as f32, -top as f32);
        self
    }

    /// Whether the event only says where pointers are now, so that a later one can be added to it.
    pub fn can_wait(&self) -> bool {
        self.source & SOURCE_CLASS_POINTER != 0 && matches!(self.action, MOVE | HOVER_MOVE)
    }

    /// Whether the samples of a newer event can be added to this one.
    pub fn goes_on_with(&self, new: &Self) -> bool {
        let kind =
            |m: &Self| (m.action, m.source, m.device, m.display, m.flags, m.meta, m.buttons, m.down_time);
        kind(self) == kind(new) && self.pointers == new.pointers && self.transform == new.transform
    }

    fn is_touch(&self) -> bool {
        self.source & SOURCE_CLASS_POINTER != 0 && TOUCH_ACTIONS.contains(&(self.action & ACTION_MASK))
    }
}

/// An angle after a transformation. 0 points up, and positive values go to the right.
fn turn(m: &Matrix, angle: f32) -> f32 {
    if angle == 0.0 && m[1] == 0.0 && m[3] == 0.0 {
        return 0.0;
    }
    let (x, y) = (angle.sin(), -angle.cos());
    let (x, y) = (m[0] * x + m[1] * y, m[3] * x + m[4] * y);
    x.atan2(-y)
}

/// The Rust side of a `MotionEvent`.
struct Event(Mutex<Motion>);

type E = Peer<Event>;

/// Makes a `MotionEvent` object.
pub(crate) fn object(env: &Env, motion: Motion) -> Result<Ref, Thrown> {
    let object: Ref =
        env.call_static("android/view/MotionEvent", "obtain", "()Landroid/view/MotionEvent;", ())?;
    let old = env.field::<i64>(object, "mNativePtr")?;
    if old != 0 {
        env.free_peer(old);
    }
    env.set_field(object, "mNativePtr", Peer::new(env, Event(Mutex::new(motion))).raw())?;
    Ok(object)
}

pub(crate) fn of_object(env: &Env, object: Ref) -> Result<Motion, Thrown> {
    let raw = env.field::<i64>(object, "mNativePtr")?;
    let event = Peer::<Event>::from_raw(env, raw);
    Ok(event.ok_or_else(|| env.throw_state("the MotionEvent was recycled"))?.0.lock().clone())
}

/// Fields of `PointerCoords` and their axes.
const FIELDS: [(&str, usize); 11] = [
    ("x", axis::X),
    ("y", axis::Y),
    ("pressure", axis::PRESSURE),
    ("size", axis::SIZE),
    ("touchMajor", axis::TOUCH_MAJOR),
    ("touchMinor", axis::TOUCH_MINOR),
    ("toolMajor", axis::TOOL_MAJOR),
    ("toolMinor", axis::TOOL_MINOR),
    ("orientation", axis::ORIENTATION),
    ("relativeX", axis::RELATIVE_X),
    ("relativeY", axis::RELATIVE_Y),
];

/// Reads a `PointerCoords`. The offset of the view is taken off, because samples are kept for the screen.
fn read_coords(env: &Env, object: Ref, offset: (f32, f32)) -> Result<Coords, Thrown> {
    if object.is_null() {
        return Err(env.throw_null("pointerCoords"));
    }
    let mut out = Coords::default();
    for (name, axis) in FIELDS {
        let value: f32 = env.field(object, name)?;
        out.set(axis, value - [offset.0, offset.1].get(axis).copied().unwrap_or(0.0));
    }
    let bits = env.field::<i64>(object, "mPackedAxisBits")? as u64;
    if bits != 0 {
        let values = env.elements::<f32>(env.field(object, "mPackedAxisValues")?)?;
        // The lowest axis is the highest bit.
        let axes = (0..axis::COUNT).filter(|a| bits << a >> 63 == 1);
        for (axis, value) in axes.zip(values.iter()) {
            out.set(axis, value);
        }
    }
    Ok(out)
}

fn initialize(env: &Env, words: &[u32]) -> Result<u64, Thrown> {
    let mut w = Words::new(words);
    let old = w.long();
    let (device, source, display, action, flags) = (w.int(), w.int(), w.int(), w.int(), w.int());
    let (edge_flags, meta, buttons, classification) = (w.int(), w.int(), w.int(), w.int());
    let offset = (w.float(), w.float());
    let precision = (w.float(), w.float());
    let (down_time, time) = (w.long(), w.long());
    let count = w.int();
    let (properties, coords) = (w.object(), w.object());
    if !(1..=16).contains(&count) {
        return Err(env.throw_argument("pointerCount must be between 1 and 16"));
    }
    let count = count as usize;
    let (properties, coords) = (env.elements::<Ref>(properties)?, env.elements::<Ref>(coords)?);
    if properties.len() < count || coords.len() < count {
        return Err(env.throw_argument("the arrays have fewer pointers than pointerCount"));
    }
    let mut event = Motion {
        device,
        source,
        display,
        action,
        flags,
        edge_flags,
        meta,
        buttons,
        classification,
        precision,
        down_time,
        ..Motion::default()
    };
    (event.transform[2], event.transform[5]) = offset;
    let mut sample = Sample { time, coords: Vec::with_capacity(count) };
    for n in 0..count {
        let one = properties.get(n);
        if one.is_null() {
            return Err(env.throw_null("pointerProperties"));
        }
        event.pointers.push(Pointer { id: env.field(one, "id")?, tool: env.field(one, "toolType")? });
        sample.coords.push(read_coords(env, coords.get(n), offset)?);
    }
    event.samples.push(sample);
    if let Some(known) = Peer::<Event>::from_raw(env, old) {
        *known.0.lock() = event;
        return Ok(old as u64);
    }
    Ok(Peer::new(env, Event(Mutex::new(event))).raw() as u64)
}

fn add_batch(env: &Env, event: E, time: i64, coords: Ref, meta: i32) -> Result<(), Thrown> {
    let (offset, count) = {
        let event = event.0.lock();
        (event.offset(), event.pointers.len())
    };
    let array = env.elements::<Ref>(coords)?;
    if array.len() < count {
        return Err(env.throw_argument("the array has fewer pointers than the event"));
    }
    let coords = (0..count).map(|n| read_coords(env, array.get(n), offset)).collect::<Result<_, _>>()?;
    let mut event = event.0.lock();
    event.meta |= meta;
    event.samples.push(Sample { time, coords });
    Ok(())
}

fn copy(env: &Env, old: Option<E>, other: E, history: bool) -> E {
    let mut motion = other.0.lock().clone();
    if !history {
        let last = motion.samples.len().saturating_sub(1);
        motion.samples.drain(..last);
    }
    match old {
        Some(old) => {
            *old.0.lock() = motion;
            old
        }
        None => Peer::new(env, Event(Mutex::new(motion))),
    }
}

fn bad_index(env: &Env) -> Thrown {
    env.throw_argument("pointerIndex out of range")
}

fn axis_value(env: &Env, event: E, axis: i32, pointer: i32, history: i32) -> Result<f32, Thrown> {
    let value = event.0.lock().axis(axis as usize, pointer as usize, history, false);
    value.ok_or_else(|| bad_index(env))
}

fn raw_axis_value(env: &Env, event: E, axis: i32, pointer: i32, history: i32) -> Result<f32, Thrown> {
    let value = event.0.lock().axis(axis as usize, pointer as usize, history, true);
    value.ok_or_else(|| bad_index(env))
}

fn pointer_coords(env: &Env, event: E, pointer: i32, history: i32, out: Ref) -> Result<(), Thrown> {
    let values: Option<Vec<f32>> = {
        let event = event.0.lock();
        FIELDS.iter().map(|(_, axis)| event.axis(*axis, pointer as usize, history, false)).collect()
    };
    let values = values.ok_or_else(|| bad_index(env))?;
    for ((name, _), value) in FIELDS.iter().zip(values) {
        env.set_field(out, name, value)?;
    }
    // The other axes go into the packed form.
    let named = |a: u8| FIELDS.iter().any(|(_, axis)| *axis == usize::from(a));
    let mut others: Vec<(u8, f32)> = {
        let event = event.0.lock();
        let coords = event.sample(history).and_then(|s| s.coords.get(pointer as usize));
        coords
            .map(|c| c.0.iter().filter(|(a, v)| !named(*a) && *v != 0.0).copied().collect())
            .unwrap_or_default()
    };
    others.sort_by_key(|(a, _)| *a);
    let bits = others.iter().fold(0u64, |bits, (a, _)| bits | 1 << (63 - u32::from(*a)));
    env.set_field(out, "mPackedAxisBits", bits as i64)?;
    let values: Vec<f32> = others.iter().map(|(_, v)| *v).collect();
    let values = if values.is_empty() { Ref::NULL } else { env.new_array_from(&values)? };
    env.set_field(out, "mPackedAxisValues", values)
}

fn pointer(env: &Env, event: &Event, index: i32) -> Result<Pointer, Thrown> {
    let found = event.0.lock().pointers.get(index as usize).copied();
    found.ok_or_else(|| bad_index(env))
}

fn properties(env: &Env, event: E, index: i32, out: Ref) -> Result<(), Thrown> {
    let one = pointer(env, &event, index)?;
    env.set_field(out, "id", one.id)?;
    env.set_field(out, "toolType", one.tool)
}

fn event_time(env: &Env, event: E, history: i32) -> Result<i64, Thrown> {
    let time = event.0.lock().sample(history).map(|s| s.time);
    time.ok_or_else(|| env.throw_argument("historyPos out of range"))
}

/// Reads the nine numbers of an `android.graphics.Matrix`.
fn matrix(env: &Env, matrix: Ref) -> Result<Matrix, Thrown> {
    let values = env.new_array::<f32>(9)?;
    env.call::<()>(matrix, "getValues", "([F)V", (values,))?;
    let mut out = IDENTITY;
    env.elements::<f32>(values)?.read(0, &mut out);
    Ok(out)
}

/// Changes what the view sees. The place on the screen stays.
fn transform(env: &Env, event: E, by: Ref) -> Result<(), Thrown> {
    let by = matrix(env, by)?;
    let mut event = event.0.lock();
    event.transform = multiply(&by, &event.transform);
    Ok(())
}

fn scale(_: &Env, event: E, by: f32) {
    let mut event = event.0.lock();
    event.transform[2] *= by;
    event.transform[5] *= by;
    event.precision = (event.precision.0 * by, event.precision.1 * by);
    let lengths =
        [axis::X, axis::Y, axis::TOUCH_MAJOR, axis::TOUCH_MINOR, axis::TOOL_MAJOR, axis::TOOL_MINOR];
    for coords in event.samples.iter_mut().flat_map(|s| &mut s.coords) {
        for axis in lengths {
            coords.set(axis, coords.get(axis) * by);
        }
    }
}

/// Fields of the native part in a parcel. The numbers of pointers and samples come first, as on a phone. The rest stays in
/// this process, so its layout is free.
fn write(env: &Env, event: E, parcel: Ref) -> Result<(), Thrown> {
    let parcel = parcel::of_object(env, parcel)?;
    let e = event.0.lock().clone();
    for value in [
        e.pointers.len() as i32,
        e.samples.len() as i32,
        e.id,
        e.device,
        e.source,
        e.display,
        e.action,
        e.action_button,
        e.flags,
        e.edge_flags,
        e.meta,
        e.buttons,
        e.classification,
    ] {
        parcel.write_i32(value);
    }
    let places = [e.precision.0, e.precision.1, e.cursor.0, e.cursor.1];
    e.transform.iter().chain(&places).for_each(|v| parcel.write_f32(*v));
    parcel.write_i64(e.down_time);
    for pointer in &e.pointers {
        parcel.write_i32(pointer.id);
        parcel.write_i32(pointer.tool);
    }
    for sample in &e.samples {
        parcel.write_i64(sample.time);
        for coords in &sample.coords {
            parcel.write_i32(coords.0.len() as i32);
            for (axis, value) in &coords.0 {
                parcel.write_i32((*axis).into());
                parcel.write_f32(*value);
            }
        }
    }
    Ok(())
}

fn read(env: &Env, old: Option<E>, parcel: Ref) -> Result<E, Thrown> {
    let p = parcel::of_object(env, parcel)?;
    let mut e = Motion::default();
    let (pointers, samples) = (p.read_i32(), p.read_i32());
    if !(1..=16).contains(&pointers) || !(1..=0xffff).contains(&samples) {
        return Err(env.throw("java/lang/RuntimeException", "Failed to read MotionEvent from parcel."));
    }
    for field in [
        &mut e.id,
        &mut e.device,
        &mut e.source,
        &mut e.display,
        &mut e.action,
        &mut e.action_button,
        &mut e.flags,
        &mut e.edge_flags,
        &mut e.meta,
        &mut e.buttons,
        &mut e.classification,
    ] {
        *field = p.read_i32();
    }
    e.transform.iter_mut().for_each(|v| *v = p.read_f32());
    e.precision = (p.read_f32(), p.read_f32());
    e.cursor = (p.read_f32(), p.read_f32());
    e.down_time = p.read_i64();
    e.pointers = (0..pointers).map(|_| Pointer { id: p.read_i32(), tool: p.read_i32() }).collect();
    for _ in 0..samples {
        let time = p.read_i64();
        let coords = (0..pointers).map(|_| {
            let count = p.read_i32().clamp(0, axis::COUNT as i32);
            Coords((0..count).map(|_| (p.read_i32() as u8, p.read_f32())).collect())
        });
        e.samples.push(Sample { time, coords: coords.collect() });
    }
    Ok(match old {
        Some(old) => {
            *old.0.lock() = e;
            old
        }
        None => Peer::new(env, Event(Mutex::new(e))),
    })
}

pub(super) fn register(reg: &mut Registry) {
    const CLASS: &str = "android/view/MotionEvent";
    reg.class(CLASS).raw(
        "nativeInitialize",
        "(JIIIIIIIIIFFFFJJI[Landroid/view/MotionEvent$PointerProperties;[Landroid/view/MotionEvent$PointerCoords;)J",
        NativeCode::raw(|env, _, words| initialize(env, words)),
    );
    macro_rules! get {
        ($name:literal, $field:ident) => {
            reg.class(CLASS).method($name, "(J)I", |_: &Env, e: E| e.0.lock().$field);
        };
    }
    macro_rules! set {
        ($name:literal, $field:ident) => {
            reg.class(CLASS).method($name, "(JI)V", |_: &Env, e: E, value: i32| e.0.lock().$field = value);
        };
    }
    get!("nativeGetId", id);
    get!("nativeGetDeviceId", device);
    get!("nativeGetSource", source);
    get!("nativeGetDisplayId", display);
    get!("nativeGetAction", action);
    get!("nativeGetActionButton", action_button);
    get!("nativeGetFlags", flags);
    get!("nativeGetEdgeFlags", edge_flags);
    get!("nativeGetMetaState", meta);
    get!("nativeGetButtonState", buttons);
    get!("nativeGetClassification", classification);
    set!("nativeSetSource", source);
    set!("nativeSetDisplayId", display);
    set!("nativeSetAction", action);
    set!("nativeSetActionButton", action_button);
    set!("nativeSetFlags", flags);
    set!("nativeSetEdgeFlags", edge_flags);
    set!("nativeSetButtonState", buttons);
    reg.class(CLASS)
        .method("nativeAddBatch", "(JJ[Landroid/view/MotionEvent$PointerCoords;I)V", add_batch)
        .method("nativeCopy", "(JJZ)J", copy)
        .method("nativeDispose", "(J)V", |_: &Env, e: E| e.free())
        .method("nativeIsTouchEvent", "(J)Z", |_: &Env, e: E| e.0.lock().is_touch())
        .method("nativeGetPointerCount", "(J)I", |_: &Env, e: E| e.0.lock().pointers.len() as i32)
        .method("nativeGetPointerId", "(JI)I", |env: &Env, e: E, n: i32| pointer(env, &e, n).map(|p| p.id))
        .method("nativeGetToolType", "(JI)I", |env: &Env, e: E, n: i32| pointer(env, &e, n).map(|p| p.tool))
        .method("nativeFindPointerIndex", "(JI)I", |_: &Env, e: E, id: i32| {
            e.0.lock().pointers.iter().position(|p| p.id == id).map_or(-1, |n| n as i32)
        })
        .method("nativeGetHistorySize", "(J)I", |_: &Env, e: E| e.0.lock().samples.len() as i32 - 1)
        .method("nativeGetEventTimeNanos", "(JI)J", event_time)
        .method("nativeGetDownTimeNanos", "(J)J", |_: &Env, e: E| e.0.lock().down_time)
        .method("nativeSetDownTimeNanos", "(JJ)V", |_: &Env, e: E, time: i64| e.0.lock().down_time = time)
        .method("nativeGetAxisValue", "(JIII)F", axis_value)
        .method("nativeGetRawAxisValue", "(JIII)F", raw_axis_value)
        .method("nativeGetPointerCoords", "(JIILandroid/view/MotionEvent$PointerCoords;)V", pointer_coords)
        .method("nativeGetPointerProperties", "(JILandroid/view/MotionEvent$PointerProperties;)V", properties)
        .method("nativeGetXOffset", "(J)F", |_: &Env, e: E| e.0.lock().offset().0)
        .method("nativeGetYOffset", "(J)F", |_: &Env, e: E| e.0.lock().offset().1)
        .method("nativeGetXPrecision", "(J)F", |_: &Env, e: E| e.0.lock().precision.0)
        .method("nativeGetYPrecision", "(J)F", |_: &Env, e: E| e.0.lock().precision.1)
        .method("nativeGetXCursorPosition", "(J)F", |_: &Env, e: E| {
            let e = e.0.lock();
            map(&e.transform, e.cursor.0, e.cursor.1).0
        })
        .method("nativeGetYCursorPosition", "(J)F", |_: &Env, e: E| {
            let e = e.0.lock();
            map(&e.transform, e.cursor.0, e.cursor.1).1
        })
        .method("nativeSetCursorPosition", "(JFF)V", |_: &Env, e: E, x: f32, y: f32| {
            let mut e = e.0.lock();
            let (dx, dy) = e.offset();
            e.cursor = (x - dx, y - dy);
        })
        .method("nativeOffsetLocation", "(JFF)V", |_: &Env, e: E, x: f32, y: f32| {
            let mut e = e.0.lock();
            e.transform[2] += x;
            e.transform[5] += y;
        })
        .method("nativeScale", "(JF)V", scale)
        .method("nativeTransform", "(JLandroid/graphics/Matrix;)V", transform)
        .method("nativeApplyTransform", "(JLandroid/graphics/Matrix;)V", transform)
        .method("nativeGetSurfaceRotation", "(J)I", |_: &Env, _: E| 0)
        .method("nativeWriteToParcel", "(JLandroid/os/Parcel;)V", write)
        .method("nativeReadFromParcel", "(JLandroid/os/Parcel;)J", read)
        .method("nativeAxisToString", "(I)Ljava/lang/String;", |_: &Env, axis: i32| {
            NAMES.get(axis as usize).map(|n| (*n).to_owned())
        })
        .method("nativeAxisFromString", "(Ljava/lang/String;)I", |_: &Env, name: String| {
            NAMES.iter().position(|n| *n == name).map_or(-1, |n| n as i32)
        });
    reg.class("android/view/KeyEvent").method("nativeNextId", "()I", |env: &Env| {
        // Any number that is not used again soon.
        env.vm().os().monotonic_nanos() as i32 & i32::MAX
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(x: f32, y: f32) -> Motion {
        let sample = Sample { time: 1, coords: vec![Coords::at(x, y, 1.0)] };
        Motion {
            source: 0x1002,
            pointers: vec![Pointer { id: 0, tool: 1 }],
            samples: vec![sample],
            ..Motion::default()
        }
    }

    #[test]
    fn views_see_their_own_coordinates() {
        let mut event = touch(100.0, 50.0);
        (event.transform[2], event.transform[5]) = (-30.0, -20.0);
        let get = |axis, raw| event.axis(axis, 0, CURRENT, raw).unwrap();
        assert_eq!((get(axis::X, false), get(axis::Y, false)), (70.0, 30.0));
        assert_eq!((get(axis::X, true), get(axis::Y, true)), (100.0, 50.0));
        assert_eq!(event.axis(axis::X, 1, CURRENT, false), None);
        assert_eq!(event.axis(axis::X, 0, 1, false), None);
    }

    #[test]
    fn matrices_apply_after_the_offset() {
        let mut event = touch(10.0, 0.0);
        event.transform[2] = 5.0;
        let double = [2.0, 0.0, 0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 1.0];
        event.transform = multiply(&double, &event.transform);
        assert_eq!(event.axis(axis::X, 0, CURRENT, false), Some(30.0));
        assert_eq!(event.axis(axis::Y, 0, CURRENT, false), Some(1.0));
    }

    #[test]
    fn a_quarter_turn_changes_the_angle() {
        let quarter = [0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        assert!((turn(&quarter, 0.0) - std::f32::consts::FRAC_PI_2).abs() < 1e-6);
    }
}
