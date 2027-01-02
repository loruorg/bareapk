//! The sound that the device makes itself (`REMOTE_SUBMIX`), for tools that show the screen on another device.

use std::collections::VecDeque;
use std::sync::{Arc, Weak};

use bareapk_media::mixer::{Frame, RATE, Resampler, Tap};
use bareapk_vm::Vm;

use super::Sound;
use crate::session::Session;

/// Old frames that the filter for another rate looks at beyond the last one.
const AHEAD: usize = 16;

/// Hears all processes as long as it exists. They are silent for everybody else meanwhile.
pub(super) struct Echo {
    session: Weak<Session>,
    /// Each process has a mixer of its own, and some come later.
    taps: Vec<(Weak<Vm>, Tap)>,
    /// The sum of the processes, as far as the filter has not taken it.
    sum: VecDeque<Frame>,
    filter: Resampler,
    rate: u32,
}

impl Echo {
    pub fn new(session: Weak<Session>, rate: u32) -> Echo {
        let mut echo =
            Echo { session, taps: Vec::new(), sum: VecDeque::new(), filter: Resampler::default(), rate };
        echo.look();
        echo
    }

    /// Finds the processes that have a mixer now.
    fn look(&mut self) {
        let Some(session) = self.session.upgrade() else { return };
        self.taps.retain(|(vm, _)| vm.strong_count() > 0);
        for vm in session.processes.runtimes() {
            if self.taps.iter().any(|(known, _)| std::ptr::eq(known.as_ptr(), Arc::as_ptr(&vm))) {
                continue;
            }
            if let Some(sound) = vm.known_extension::<Sound>() {
                self.taps.push((Arc::downgrade(&vm), sound.tap()));
            }
        }
    }

    /// The next frames. It is silent where nothing plays.
    pub fn take(&mut self, count: usize) -> Vec<Frame> {
        self.look();
        let step = f64::from(RATE) / f64::from(self.rate.max(1));
        let need = (count as f64 * step) as usize + AHEAD;
        let mut new = vec![[0.0; 2]; need.saturating_sub(self.sum.len())];
        self.taps.iter().for_each(|(_, tap)| tap.add_to(&mut new));
        self.sum.extend(new);
        let mut out = vec![[0.0; 2]; count];
        let sum = &mut self.sum;
        self.filter.run(step, &mut out, || sum.pop_front());
        // Two loud processes together can be too loud.
        out.iter_mut().flatten().for_each(|v| *v = v.clamp(-1.0, 1.0));
        out
    }
}
