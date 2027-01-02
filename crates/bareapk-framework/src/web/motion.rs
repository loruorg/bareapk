//! How the phone moves, for pages.

use std::sync::{Arc, OnceLock, Weak};

use bareapk_vm::Vm;
use bareapk_web::page::Motion;
use parking_lot::Mutex;

use super::Web;
use crate::sensors::{self, Event, Listener};

/// `Sensor.TYPE_ACCELEROMETER` and `Sensor.TYPE_GRAVITY`.
const ACCELEROMETER: i32 = 1;
const GRAVITY: i32 = 9;

pub(super) struct Ear {
    web: Weak<Web>,
    now: Mutex<Motion>,
    /// The kinds of sensors that it hears, in the order in which they tell about one moment.
    kinds: OnceLock<Vec<i32>>,
}

impl Ear {
    pub fn new(web: &Arc<Web>, vm: &Vm) -> Arc<Self> {
        let ear = Arc::new(Self { web: Arc::downgrade(web), now: Mutex::default(), kinds: OnceLock::new() });
        // Nobody hears anything before the first movement.
        ear.kinds.get_or_init(|| sensors::follow(vm, &(ear.clone() as Arc<dyn Listener>)));
        ear
    }

    pub fn now(&self) -> Motion {
        *self.now.lock()
    }
}

impl Listener for Ear {
    fn hear(&self, event: Event) {
        let kinds = self.kinds.get().map(Vec::as_slice).unwrap_or_default();
        let [x, y, z, ..] = event.values;
        let motion = {
            let mut now = self.now.lock();
            match event.kind {
                ACCELEROMETER => {
                    now.acceleration = [x, y, z];
                    // A phone without a sensor for gravity feels it here.
                    if !kinds.contains(&GRAVITY) {
                        now.gravity = [x, y, z];
                    }
                }
                GRAVITY => now.gravity = [x, y, z],
                _ => now.turning = [x, y, z],
            }
            *now
        };
        // All sensors tell about the same moment, and this one is the last.
        if kinds.last() == Some(&event.kind)
            && let Some(web) = self.web.upgrade()
        {
            for page in web.open_views().iter().filter_map(|view| view.open_page()) {
                page.set_motion(motion);
            }
        }
    }
}
