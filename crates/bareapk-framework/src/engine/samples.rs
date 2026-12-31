//! Which Java code the main thread runs until the first picture. It is for those who make the start faster.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use bareapk_control::{Failure, FailureKind};
use bareapk_vm::{Env, Global, Ref, Thrown};

use super::Runtime;
use crate::java;
use crate::screen;

/// The `java.lang.Thread` of the main thread, in the extensions of its runtime.
#[derive(Default)]
struct MainThread(OnceLock<Global>);

/// Remembers the calling thread as the one to look at.
pub(crate) fn note_main_thread(env: &Env) -> Result<(), Thrown> {
    let thread = env.call_static::<Ref>("java/lang/Thread", "currentThread", "()Ljava/lang/Thread;", ())?;
    env.vm().extension::<MainThread>().0.get_or_init(|| env.global(thread));
    Ok(())
}

/// The methods on the stack of a thread, the outermost first. The innermost has its line.
fn stack(env: &Env, thread: Ref) -> Result<Vec<String>, Thrown> {
    let types = "()[Ljava/lang/StackTraceElement;";
    let all: Ref = env.call(thread, "getStackTrace", types, ())?;
    let mut out = Vec::new();
    for (depth, element) in env.elements::<Ref>(all)?.iter().enumerate() {
        let part = |name: &str| java::text_field(env, element, name).map(Option::unwrap_or_default);
        let mut text = format!("{}.{}", part("declaringClass")?, part("methodName")?);
        if depth == 0 {
            text += &format!(":{}", env.field::<i32>(element, "lineNumber")?);
        }
        out.push(text);
    }
    out.reverse();
    Ok(out)
}

impl Runtime {
    /// The names of the system services that exist now, in the order in which the app asked for them.
    pub fn services_made(&self) -> Vec<String> {
        crate::services::made(&self.vm)
    }

    /// Looks at the main thread again and again until the first picture, at most for `most`. Gives each stack, the outermost
    /// method first, with how often it was there. The looks make the start slower.
    pub fn sample_start(
        &self,
        pause: Duration,
        most: Duration,
    ) -> Result<HashMap<Vec<String>, u32>, Failure> {
        self.sample(pause, most, || screen::of(&self.vm).frames() == 0)
    }

    /// The same for `time` from now on, for a test that wants to know what an app does so long.
    pub fn sample_main(&self, pause: Duration, time: Duration) -> Result<HashMap<Vec<String>, u32>, Failure> {
        self.sample(pause, time, || true)
    }

    fn sample(
        &self,
        pause: Duration,
        most: Duration,
        goes_on: impl Fn() -> bool,
    ) -> Result<HashMap<Vec<String>, u32>, Failure> {
        let failed = |text: String| Failure::new(FailureKind::Internal, format!("no samples: {text}"));
        let env = self.vm.attach("samples", true).map_err(|e| failed(e.to_string()))?;
        let mut out = HashMap::new();
        let start = Instant::now();
        while start.elapsed() < most && goes_on() && !self.session.has_ended() {
            if let Some(thread) = self.vm.extension::<MainThread>().0.get() {
                let seen = env.round(|| stack(&env, thread.get(&env)));
                let seen = seen.map_err(|thrown| failed(env.describe(env.catch(thrown))))?;
                *out.entry(seen).or_default() += 1;
            }
            env.blocking(|| std::thread::sleep(pause));
        }
        Ok(out)
    }
}
