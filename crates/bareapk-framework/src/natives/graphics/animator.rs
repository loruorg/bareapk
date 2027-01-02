//! `RenderNodeAnimator`, its interpolators, and `CanvasProperty`.

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_gfx::animation::{Curve, NodeAnimator, PaintValue, Property, Subject, Value};
use bareapk_gfx::canvas::Node;
use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use super::paint::{PaintRef, paint_or_default};
use super::peers::floats_at;
use crate::natives::os::binder;

/// `RenderNodeAnimator`.
pub(crate) struct AnimatorPeer {
    animator: Arc<NodeAnimator>,
    node: Mutex<Option<Arc<Node>>>,
}

/// `CanvasProperty<Float>`.
pub(super) struct ValuePeer(pub Arc<Value>);
/// `CanvasProperty<Paint>`.
pub(super) struct PaintValuePeer(pub Arc<PaintValue>);
/// An interpolator that runs without Java.
pub(super) struct CurvePeer(pub Curve);

type A = Peer<AnimatorPeer>;

impl AnimatorPeer {
    pub fn attach(&self, node: &Arc<Node>) {
        *self.node.lock() = Some(node.clone());
        node.add_animator(self.animator.clone());
    }
}

fn new(env: &Env, subject: Subject, goal: f32) -> A {
    Peer::new(
        env,
        AnimatorPeer { animator: Arc::new(NodeAnimator::new(subject, goal)), node: Mutex::default() },
    )
}

fn of_property(env: &Env, number: i32, goal: f32) -> Result<A, Thrown> {
    let property = u32::try_from(number).ok().and_then(Property::from_index);
    let property = property.ok_or_else(|| env.throw_argument("no such property of a node"))?;
    Ok(new(env, Subject::Property(property), goal))
}

fn of_paint(env: &Env, paint: Peer<PaintValuePeer>, field: i32, goal: f32) -> A {
    let paint = paint.0.clone();
    new(env, if field == 0 { Subject::StrokeWidth(paint) } else { Subject::PaintAlpha(paint) }, goal)
}

fn of_reveal(env: &Env, x: i32, y: i32, from: f32, to: f32) -> A {
    let made = new(env, Subject::Reveal(x as f32, y as f32), to);
    made.animator.set_from(from);
    made
}

/// Makes a function that calls Java code with an object. A thread that the runtime does not know belongs to it meanwhile, with
/// a `Thread` object, because code such as `Handler.sendMessage` reads variables of its thread.
pub(crate) fn callback(
    env: &Env,
    object: Ref,
    call: impl Fn(&Env, Ref) -> Result<(), Thrown> + Send + Sync + 'static,
) -> Arc<dyn Fn() + Send + Sync> {
    let object: Global = env.global(object);
    let vm: std::sync::Weak<Vm> = Arc::downgrade(env.vm());
    Arc::new(move || {
        let Some(vm) = vm.upgrade() else { return };
        // Nobody waits for a result here, so an exception of the app ends with the call.
        let run = |env: &Env| env.managed(|| env.ignore(call(env, object.get(env))));
        match vm.current() {
            Some(env) => _ = run(env),
            // Without room for one more thread, nobody hears of it.
            None => _ = binder::attach(&vm).map(|env| run(&env)),
        }
    })
}

fn set_listener(env: &Env, a: A, listener: Ref) {
    let listener = listener.non_null().map(|object| {
        callback(env, object, |env, object| {
            const CLASS: &str = "android/graphics/animation/RenderNodeAnimator";
            let descriptor = "(Landroid/graphics/animation/RenderNodeAnimator;)V";
            env.call_static(CLASS, "callOnFinished", descriptor, (object,))
        })
    });
    a.animator.set_listener(listener);
}

fn register_animators(reg: &mut Registry) {
    reg.class("android/graphics/animation/RenderNodeAnimator")
        .method("nCreateAnimator", "(IF)J", of_property)
        .method(
            "nCreateCanvasPropertyFloatAnimator",
            "(JF)J",
            |env: &Env, value: Peer<ValuePeer>, goal: f32| new(env, Subject::Value(value.0.clone()), goal),
        )
        .method("nCreateCanvasPropertyPaintAnimator", "(JIF)J", of_paint)
        .method("nCreateRevealAnimator", "(IIFF)J", of_reveal)
        .method("nSetStartValue", "(JF)V", |_: &Env, a: A, v: f32| a.animator.set_from(v))
        .method("nSetDuration", "(JJ)V", |_: &Env, a: A, ms: i64| a.animator.time(|t| t.duration = ms))
        .method("nGetDuration", "(J)J", |_: &Env, a: A| a.animator.time(|t| t.duration))
        .method("nSetStartDelay", "(JJ)V", |_: &Env, a: A, ms: i64| a.animator.time(|t| t.delay = ms))
        .method("nSetInterpolator", "(JJ)V", |_: &Env, a: A, curve: Peer<CurvePeer>| {
            a.animator.time(|t| t.curve = curve.0.clone());
            // Java code makes one for each animator and gives it away here.
            curve.free();
        })
        // Frames of the app and of animators never wait for each other here.
        .method("nSetAllowRunningAsync", "(JZ)V", |_: &Env, _: A, _: bool| {})
        .method("nSetListener", "(JLandroid/graphics/animation/RenderNodeAnimator;)V", set_listener)
        .method("nStart", "(J)V", |_: &Env, a: A| {
            let node = a.node.lock().clone();
            a.animator.start(node.as_deref());
        })
        .method("nEnd", "(J)V", |_: &Env, a: A| a.animator.end());
    reg.class("android/graphics/CanvasProperty")
        .method("nCreateFloat", "(F)J", |env: &Env, v: f32| {
            Peer::new(env, ValuePeer(Arc::new(Value::new(v))))
        })
        .method("nCreatePaint", "(J)J", |env: &Env, p: PaintRef| {
            Peer::new(env, PaintValuePeer(Arc::new(PaintValue::new(paint_or_default(p)))))
        });
}

fn curve(env: &Env, curve: Curve) -> Peer<CurvePeer> {
    Peer::new(env, CurvePeer(curve))
}

fn register_curves(reg: &mut Registry) {
    reg.class("android/graphics/animation/NativeInterpolatorFactory")
        .method("createAccelerateDecelerateInterpolator", "()J", |env: &Env| {
            curve(env, Curve::AccelerateDecelerate)
        })
        .method("createLinearInterpolator", "()J", |env: &Env| curve(env, Curve::Linear))
        .method("createBounceInterpolator", "()J", |env: &Env| curve(env, Curve::Bounce))
        .method("createAccelerateInterpolator", "(F)J", |env: &Env, v: f32| curve(env, Curve::Accelerate(v)))
        .method("createDecelerateInterpolator", "(F)J", |env: &Env, v: f32| curve(env, Curve::Decelerate(v)))
        .method("createAnticipateInterpolator", "(F)J", |env: &Env, v: f32| curve(env, Curve::Anticipate(v)))
        .method("createOvershootInterpolator", "(F)J", |env: &Env, v: f32| curve(env, Curve::Overshoot(v)))
        .method("createAnticipateOvershootInterpolator", "(F)J", |env: &Env, v: f32| {
            curve(env, Curve::AnticipateOvershoot(v))
        })
        .method("createCycleInterpolator", "(F)J", |env: &Env, v: f32| curve(env, Curve::Cycle(v)))
        .method("createPathInterpolator", "([F[F)J", |env: &Env, times: Ref, values: Ref| {
            let points = Curve::Points(env.read_array(times)?, env.read_array(values)?);
            Ok::<Peer<CurvePeer>, Thrown>(curve(env, points))
        })
        .method("createLutInterpolator", "([F)J", |env: &Env, values: Ref| {
            Ok::<Peer<CurvePeer>, Thrown>(curve(env, Curve::Table(env.read_array(values)?)))
        });
}

/// `android.graphics.Interpolator`: values at key times, used by old view animations of matrices.
struct Keys {
    /// How many values one key time has.
    width: usize,
    /// Milliseconds. The platform reads times as numbers without a sign.
    times: Vec<u32>,
    values: Vec<f32>,
    /// Four numbers for the curve after each key.
    blends: Vec<[f32; 4]>,
    repeats: f32,
    mirror: bool,
}

/// `Interpolator.Result`.
const NORMAL: i32 = 0;
const BEFORE: i32 = 1;
const AFTER: i32 = 2;

impl Keys {
    fn new(width: i32, count: i32) -> Self {
        let (width, count) = (width.max(0) as usize, count.max(0) as usize);
        Self {
            width,
            times: vec![0; count],
            values: vec![0.0; width * count],
            blends: vec![[0.0; 4]; count],
            repeats: 1.0,
            mirror: false,
        }
    }

    /// The time inside of one run, and whether all runs are over.
    fn wrap(&self, time: u32, first: u32, last: u32) -> (u32, bool) {
        let length = last.wrapping_sub(first).max(1);
        let inside = time.wrapping_sub(first);
        let end = (self.repeats * length as f32).floor() as u32;
        if inside >= end {
            let part = self.repeats.fract();
            let whole = part == 0.0 && self.repeats > 0.0;
            let inside = if whole { length } else { (part * length as f32).floor() as u32 };
            return (first.wrapping_add(inside), true);
        }
        let inside = inside % (length << u32::from(self.mirror));
        let inside = if inside > length { (length << 1) - inside } else { inside };
        (first.wrapping_add(inside), false)
    }

    fn at(&self, time: i32) -> (i32, Vec<f32>) {
        let (Some(first), Some(last)) = (self.times.first(), self.times.last()) else {
            return (NORMAL, vec![0.0; self.width]);
        };
        let row = |i: usize| self.values[i * self.width..][..self.width].to_vec();
        let mut result = NORMAL;
        let mut time = time as u32;
        if self.repeats != 1.0 {
            let over;
            (time, over) = self.wrap(time, *first, *last);
            result = if over { AFTER } else { NORMAL };
        }
        let after = self.times.partition_point(|t| *t < time);
        if after == self.times.len() {
            return (AFTER, row(after - 1));
        }
        if self.times[after] == time {
            return (result, row(after));
        }
        if after == 0 {
            return (BEFORE, row(0));
        }
        let (from, to) = (self.times[after - 1], self.times[after]);
        let part = blend((time - from) as f32 / (to - from) as f32, self.blends[after - 1]);
        let mixed = row(after - 1).iter().zip(row(after)).map(|(a, b)| a + (b - a) * part).collect();
        (result, mixed)
    }
}

/// The height of a curve with two control points at a place along it, in the whole numbers that the platform uses.
fn blend(x: f32, [x1, y1, x2, y2]: [f32; 4]) -> f32 {
    const ONE: i32 = 1 << 14;
    let whole = |v: f32| {
        if v <= 0.0 {
            0
        } else if v >= 1.0 {
            ONE
        } else {
            (v * 65536.0) as i32 >> 2
        }
    };
    let mul = |a: i32, b: i32| (a * b + ONE / 2) >> 14;
    let curve = |p: i32, q: i32| {
        let (a, b, c) = (3 * p, 3 * (q - 2 * p), 3 * (p - q) + ONE);
        move |t: i32| mul(mul(mul(c, t) + b, t) + a, t)
    };
    let x = whole(x);
    if x == 0 || x == ONE {
        return x as f32 / ONE as f32;
    }
    let along = curve(whole(x1), whole(x2));
    let (mut t, mut step) = (ONE / 2, ONE / 2);
    for _ in 0..13 {
        step >>= 1;
        t += if x < along(t) { -step } else { step };
    }
    curve(whole(y1), whole(y2))(t) as f32 / ONE as f32
}

fn set_key(
    env: &Env,
    keys: Peer<Mutex<Keys>>,
    index: i32,
    time: i32,
    values: Ref,
    curve: Ref,
) -> Result<(), Thrown> {
    let width = keys.lock().width;
    let values = floats_at(env, values, 0, width as i32)?;
    let curve = match curve.non_null() {
        Some(curve) => floats_at(env, curve, 0, 4)?.try_into().unwrap_or_default(),
        // A straight line.
        None => [0.333_333_34, 0.333_333_34, 0.666_666_7, 0.666_666_7],
    };
    let mut keys = keys.lock();
    let index = index as usize;
    if index >= keys.times.len() {
        return Err(env.throw("java/lang/IndexOutOfBoundsException", "no such key time"));
    }
    keys.times[index] = time as u32;
    keys.blends[index] = curve;
    keys.values[index * width..][..width].copy_from_slice(&values);
    Ok(())
}

fn register_keys(reg: &mut Registry) {
    type K = Peer<Mutex<Keys>>;
    reg.class("android/graphics/Interpolator")
        .method("nativeConstructor", "(II)J", |env: &Env, width: i32, count: i32| {
            Peer::new(env, Mutex::new(Keys::new(width, count)))
        })
        // Zero for an object whose constructor did not get to its end, because its thread ended.
        .method("nativeDestructor", "(J)V", |_: &Env, keys: Option<K>| keys.map_or((), K::free))
        .method("nativeReset", "(JII)V", |_: &Env, keys: K, width: i32, count: i32| {
            *keys.lock() = Keys::new(width, count);
        })
        .method("nativeSetKeyFrame", "(JII[F[F)V", set_key)
        .method("nativeSetRepeatMirror", "(JFZ)V", |_: &Env, keys: K, repeats: f32, mirror: bool| {
            let mut keys = keys.lock();
            (keys.repeats, keys.mirror) = (repeats, mirror);
        })
        .method("nativeTimeToValues", "(JI[F)I", |env: &Env, keys: K, time: i32, to: Ref| {
            let (result, values) = keys.lock().at(time);
            if let Some(to) = to.non_null() {
                env.array_range::<f32>(to, 0, values.len() as i32)?.write(0, &values);
            }
            Ok::<i32, Thrown>(result)
        });
}

/// How many objects of Java use the same native object, by its number.
#[derive(Default)]
struct Users(Mutex<HashMap<i64, u32>>);

fn register_users(reg: &mut Registry) {
    reg.class("com/android/internal/util/VirtualRefBasePtr")
        .method("nIncStrong", "(J)V", |env: &Env, raw: i64| {
            *env.vm().extension::<Users>().0.lock().entry(raw).or_default() += 1;
        })
        .method("nDecStrong", "(J)V", |env: &Env, raw: i64| {
            let users = env.vm().extension::<Users>();
            let last = {
                let mut all = users.0.lock();
                let left = all.get(&raw).map_or(0, |n| n.saturating_sub(1));
                if left == 0 {
                    all.remove(&raw)
                } else {
                    all.insert(raw, left)
                };
                left == 0
            };
            if last {
                env.free_peer(raw);
            }
        });
}

pub(super) fn register(reg: &mut Registry) {
    register_users(reg);
    register_animators(reg);
    register_curves(reg);
    register_keys(reg);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_between_keys() {
        let mut keys = Keys::new(1, 2);
        keys.times = vec![100, 200];
        keys.values = vec![0.0, 10.0];
        keys.blends[0] = [0.333_333_34, 0.333_333_34, 0.666_666_7, 0.666_666_7];
        assert_eq!(keys.at(50), (BEFORE, vec![0.0]));
        assert_eq!(keys.at(300), (AFTER, vec![10.0]));
        let (result, middle) = keys.at(150);
        assert!(result == NORMAL && (middle[0] - 5.0).abs() < 2e-3, "{middle:?}");
        (keys.repeats, keys.mirror) = (2.0, true);
        assert!((keys.at(225).1[0] - 7.5).abs() < 0.01);
        // Two runs with a mirror end where they began, but the platform stays at the last value.
        assert_eq!(keys.at(301), (AFTER, vec![10.0]));
        (keys.repeats, keys.mirror) = (1.0, false);
        assert_eq!(keys.at(-5), (AFTER, vec![10.0]));
    }
}
