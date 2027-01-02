//! `android.hardware.SystemSensorManager`.

use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use bareapk_vm::{Env, Global, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use crate::natives::os::looper::{self, Looper};
use crate::raw::nothing;
use crate::sensors::{self, Event, Listener, MOST_VALUES};

const MANAGER: &str = "android/hardware/SystemSensorManager";
const QUEUE: &str = "android/hardware/SystemSensorManager$BaseEventQueue";
/// `SensorManager.SENSOR_STATUS_ACCURACY_HIGH`.
const EXACT: i32 = 3;
/// `BAD_VALUE` of the platform, for a sensor that does not exist.
const BAD_VALUE: i32 = -22;

/// So many events wait for a slow app. Then the oldest ones go.
const MOST: usize = 64;

/// The Rust side of a `BaseEventQueue`.
struct Queue {
    me: Weak<Queue>,
    looper: Arc<Looper>,
    /// A weak reference of Java to the queue.
    queue: Global,
    /// What the app has not seen yet, the oldest first. A main thread that was late hears of a short movement too.
    waiting: Mutex<VecDeque<Event>>,
    is_posted: AtomicBool,
    /// The handles of the sensors that the app listens to.
    is_on: Mutex<BTreeSet<i32>>,
}

type Handle = Peer<Arc<Queue>>;

impl Listener for Queue {
    fn hear(&self, event: Event) {
        let Some(own) = self.me.upgrade() else { return };
        let mut waiting = self.waiting.lock();
        if waiting.len() == MOST {
            waiting.pop_front();
        }
        waiting.push_back(event);
        drop(waiting);
        if !self.is_posted.swap(true, Ordering::AcqRel) {
            self.looper.post(move |env| own.give(env));
        }
    }
}

impl Queue {
    /// The queue of Java, as long as the app has it.
    fn object(&self, env: &Env) -> Result<Option<Ref>, Thrown> {
        Ok(env.call::<Ref>(self.queue.get(env), "get", "()Ljava/lang/Object;", ())?.non_null())
    }

    fn give(&self, env: &Env) -> Result<(), Thrown> {
        self.is_posted.store(false, Ordering::Release);
        let all = std::mem::take(&mut *self.waiting.lock());
        let Some(queue) = self.object(env)? else { return Ok(()) };
        // Java code takes as many values as it wants.
        for event in all {
            let array = env.new_array::<f32>(MOST_VALUES)?;
            env.elements::<f32>(array)?.write(0, &event.values);
            env.call::<()>(
                queue,
                "dispatchSensorEvent",
                "(I[FIJ)V",
                (event.handle, array, EXACT, event.time),
            )?;
        }
        Ok(())
    }
}

/// Fills in a `Sensor` of Java. False behind the last one.
fn describe(env: &Env, _manager: i64, object: Ref, index: i32) -> Result<bool, Thrown> {
    let handle = index.saturating_add(1);
    let all = sensors::all(env.vm());
    let Some(sensor) = sensors::at(&all, handle) else { return Ok(false) };
    for (field, text) in
        [("mName", &sensor.name), ("mVendor", &sensor.vendor), ("mStringType", &sensor.string_kind)]
    {
        env.set_field(object, field, env.new_string(text)?)?;
    }
    let permission = env.new_string(sensor.permission.unwrap_or_default())?;
    env.set_field(object, "mRequiredPermission", permission)?;
    env.set_field(object, "mFlags", sensor.flags())?;
    env.set_field(object, "mVersion", sensor.version)?;
    env.set_field(object, "mHandle", handle)?;
    env.set_field(object, "mType", sensor.kind)?;
    env.set_field(object, "mMaxRange", sensor.range)?;
    env.set_field(object, "mResolution", sensor.resolution)?;
    env.set_field(object, "mPower", sensor.power)?;
    env.set_field(object, "mMinDelay", sensor.delays.0)?;
    env.set_field(object, "mMaxDelay", sensor.delays.1)?;
    env.call::<()>(object, "setId", "(I)V", (handle,))?;
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
fn init(
    env: &Env,
    _manager: i64,
    queue: Ref,
    messages: Ref,
    _package: Ref,
    _mode: i32,
    _own_package: Ref,
    _attribution: Ref,
) -> Result<Handle, Thrown> {
    let (looper, queue) = (looper::of_queue(env, messages)?, env.global(queue));
    let made = Arc::new_cyclic(|me| Queue {
        me: me.clone(),
        looper,
        queue,
        waiting: Mutex::default(),
        is_posted: AtomicBool::new(false),
        is_on: Mutex::default(),
    });
    Ok(Peer::new(env, made))
}

fn listener(queue: &Handle) -> Arc<dyn Listener> {
    Arc::<Queue>::clone(queue)
}

fn enable(env: &Env, queue: Handle, handle: i32, period_us: i32, _latency_us: i32) -> i32 {
    if !sensors::listen(env.vm(), &listener(&queue), handle, period_us) {
        return BAD_VALUE;
    }
    queue.is_on.lock().insert(handle);
    0
}

fn disable(env: &Env, queue: Handle, handle: i32) -> i32 {
    sensors::forget(env.vm(), &listener(&queue), Some(handle));
    queue.waiting.lock().retain(|event| event.handle != handle);
    if queue.is_on.lock().remove(&handle) { 0 } else { BAD_VALUE }
}

/// No sensor keeps old values, so the end of a flush comes at once.
fn flush(_: &Env, queue: Handle) -> i32 {
    let own = Arc::<Queue>::clone(&queue);
    queue.looper.post(move |env| {
        let Some(object) = own.object(env)? else { return Ok(()) };
        let is_on = own.is_on.lock().clone();
        for handle in is_on {
            env.call::<()>(object, "dispatchFlushCompleteEvent", "(I)V", (handle,))?;
        }
        Ok(())
    });
    0
}

fn destroy(env: &Env, queue: Handle) {
    sensors::forget(env.vm(), &listener(&queue), None);
    queue.free();
}

pub(super) fn register(reg: &mut Registry) {
    nothing(
        reg,
        MANAGER,
        &[
            ("nativeClassInit", "()V"),
            ("nativeGetDynamicSensors", "(JLjava/util/List;)V"),
            ("nativeGetRuntimeSensors", "(JILjava/util/List;)V"),
            ("nativeIsDataInjectionEnabled", "(J)Z"),
            ("nativeDestroyDirectChannel", "(JI)V"),
            ("nativeSetOperationParameter", "(JII[F[I)I"),
        ],
    );
    reg.class(MANAGER).method("nativeCreate", "(Ljava/lang/String;)J", |_: &Env, _package: Ref| 1i64).method(
        "nativeGetSensorAtIndex",
        "(JLandroid/hardware/Sensor;I)Z",
        describe,
    );
    reg.class(QUEUE)
        .method(
            "nativeInitBaseEventQueue",
            "(JLjava/lang/ref/WeakReference;Landroid/os/MessageQueue;Ljava/lang/String;ILjava/lang/String;Ljava/lang/String;)J",
            init,
        )
        .method("nativeEnableSensor", "(JIII)I", enable)
        .method("nativeDisableSensor", "(JI)I", disable)
        .method("nativeFlushSensor", "(J)I", flush)
        .method("nativeDestroySensorEventQueue", "(J)V", destroy);
}
