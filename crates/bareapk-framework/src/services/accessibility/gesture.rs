//! Gestures of accessibility services: fingers that go along paths, as a person would move them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_control::{Engine, PointerAction, Request};
use bareapk_vm::{Env, Global, Ref, Thrown, Vm};

use crate::natives::os::looper;

/// A finger at one time of the gesture.
struct Point {
    /// Number of the path that the finger follows, and of the one that it goes on from, or -1.
    path: i32,
    before: i32,
    is_start: bool,
    is_end: bool,
    x: f32,
    y: f32,
}

/// All fingers at one time.
struct Step {
    after: Duration,
    points: Vec<Point>,
}

fn read(env: &Env, steps: Ref) -> Result<Vec<Step>, Thrown> {
    let mut out = Vec::new();
    let list: Ref = env.call(steps, "getList", "()Ljava/util/List;", ())?;
    crate::java::for_each(env, list, |step| {
        let count: i32 = env.field(step, "numTouchPoints")?;
        let points = env.elements::<Ref>(env.field(step, "touchPoints")?)?;
        let points = points.iter().take(count.max(0) as usize).map(|point| {
            Ok(Point {
                path: env.field(point, "mStrokeId")?,
                before: env.field(point, "mContinuedStrokeId")?,
                is_start: env.field(point, "mIsStartOfPath")?,
                is_end: env.field(point, "mIsEndOfPath")?,
                x: env.field(point, "mX")?,
                y: env.field(point, "mY")?,
            })
        });
        let after: i64 = env.field(step, "timeSinceGestureStart")?;
        let points = points.collect::<Result<_, Thrown>>()?;
        out.push(Step { after: Duration::from_millis(after.max(0) as u64), points });
        Ok(())
    })?;
    Ok(out)
}

/// Moves the fingers. Gives false when the screen did not take them.
fn play(vm: &Arc<Vm>, steps: &[Step]) -> bool {
    let Some(engine) = crate::engine::shell::engine(vm) else { return false };
    // Each finger with the path that it follows. A path that goes on from another one keeps the finger.
    let mut fingers: Vec<Option<i32>> = Vec::new();
    let start = Instant::now();
    for step in steps {
        std::thread::sleep(step.after.saturating_sub(start.elapsed()));
        for point in &step.points {
            let of = |path: i32| fingers.iter().position(|f| *f == Some(path));
            let known = of(point.path).or_else(|| of(point.before).filter(|_| point.before >= 0));
            let action = match (known, point.is_end) {
                (None, _) if !point.is_start => continue,
                (None, _) => PointerAction::Down,
                (Some(_), true) => PointerAction::Up,
                (Some(_), false) => PointerAction::Move,
            };
            let finger = known.or_else(|| fingers.iter().position(Option::is_none)).unwrap_or(fingers.len());
            if finger == fingers.len() {
                fingers.push(None);
            }
            fingers[finger] = Some(point.path).filter(|_| action != PointerAction::Up);
            let (x, y) = (point.x, point.y);
            let request = Request::Pointer { action, pointer: finger as u32, x, y, pressure: 1.0 };
            if engine.handle(request).is_err() {
                return false;
            }
        }
    }
    true
}

/// Starts a gesture. `client` is the `IAccessibilityServiceClient` that hears how it ended, by the number of the gesture.
pub(super) fn start(env: &Env, client: Arc<Global>, number: i32, steps: Ref) -> Result<(), Thrown> {
    let steps = read(env, steps)?;
    let vm = env.vm().clone();
    let run = move || {
        let is_done = play(&vm, &steps);
        if let Some(main) = looper::main(&vm) {
            main.post(move |env| {
                env.call(client.get(env), "onPerformGestureResult", "(IZ)V", (number, is_done))
            });
        }
    };
    let thread = std::thread::Builder::new().name("gesture".into()).spawn(run);
    thread.map(drop).map_err(|e| env.throw_state(&format!("no thread for the gesture: {e}")))
}
