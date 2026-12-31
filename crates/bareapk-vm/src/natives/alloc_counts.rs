//! `Debug.startAllocCounting` and its answers. The runtime counts bytes and collections. Nobody counts single objects, or what
//! one thread does, and those answers are 0.

use std::sync::Mutex;

use crate::{Env, Registry};

/// `VMDebug.KIND_GLOBAL_*`, with the place of each in [`Counts`].
const KINDS: [(i32, usize); 3] = [(1 << 1, 0), (1 << 3, 1), (1 << 4, 2)];

/// Bytes that were handed out, bytes that came back, and collections.
type Counts = [u64; 3];

#[derive(Default)]
struct Counting(Mutex<State>);

#[derive(Default)]
struct State {
    /// What the runtime had counted when the app began to ask, while it still counts.
    since: Option<Counts>,
    /// What there was at the end.
    last: Counts,
}

impl State {
    fn read(&self, now: Counts) -> Counts {
        self.since.map_or(self.last, |since| std::array::from_fn(|n| now[n].saturating_sub(since[n])))
    }

    fn reset(&mut self, kinds: i32, now: Counts) {
        for (_, at) in KINDS.iter().filter(|(kind, _)| kinds & kind != 0) {
            self.last[*at] = 0;
            if let Some(since) = &mut self.since {
                since[*at] = now[*at];
            }
        }
    }
}

fn now(env: &Env) -> Counts {
    let heap = env.vm().heap();
    let given = heap.handed_out();
    [given, given.saturating_sub(heap.used() as u64), env.vm().gc_stats().count]
}

fn with<R>(env: &Env, run: impl FnOnce(&mut State, Counts) -> R) -> R {
    let now = now(env);
    let counting = env.vm().extension::<Counting>();
    let mut state = counting.0.lock().unwrap_or_else(|e| e.into_inner());
    run(&mut state, now)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("dalvik/system/VMDebug")
        .method("startAllocCounting", "()V", |env: &Env| {
            with(env, |state, now| *state = State { since: Some(now), last: Counts::default() });
        })
        .method("stopAllocCounting", "()V", |env: &Env| {
            with(env, |state, now| *state = State { since: None, last: state.read(now) });
        })
        .method("resetAllocCount", "(I)V", |env: &Env, kinds: i32| {
            with(env, |state, now| state.reset(kinds, now));
        })
        .method("getAllocCount", "(I)I", |env: &Env, kind: i32| {
            let place = KINDS.iter().find(|(known, _)| *known == kind).map(|(_, at)| *at);
            let count = place.map_or(0, |at| with(env, |state, now| state.read(now)[at]));
            i32::try_from(count).unwrap_or(i32::MAX)
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_begin_with_the_question_and_stay_after_it() {
        let mut state = State { since: Some([100, 10, 1]), last: [0; 3] };
        assert_eq!(state.read([150, 30, 2]), [50, 20, 1]);
        state.reset(1 << 1, [150, 30, 2]);
        assert_eq!(state.read([160, 30, 2]), [10, 20, 1]);
        let mut state = State { since: None, last: state.read([160, 30, 2]) };
        assert_eq!(state.read([999, 999, 999]), [10, 20, 1]);
        state.reset(-1, [999; 3]);
        assert_eq!(state.read([999; 3]), [0; 3]);
    }
}
