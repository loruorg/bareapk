//! How the phone moves, for pages.

use std::sync::{Arc, Weak};

use bareapk_vm::Vm;
use bareapk_web::page::Motion;
use parking_lot::Mutex;

use super::Web;
use crate::sensors::{self, Event, Listener};

pub(super) struct Ear {
    web: Weak<Web>,
    now: Mutex<Motion>,
}

impl Ear {
    pub fn new(web: &Arc<Web>, vm: &Vm) -> Arc<Self> {
        let ear = Arc::new(Self { web: Arc::downgrade(web), now: Mutex::default() });
        sensors::follow(vm, &(ear.clone() as Arc<dyn Listener>));
        ear
    }

    pub fn now(&self) -> Motion {
        *self.now.lock()
    }
}

impl Listener for Ear {
    fn hear(&self, event: Event) {
        let motion = {
            let mut now = self.now.lock();
            match event.handle {
                1 => now.acceleration = event.values,
                2 => now.turning = event.values,
                _ => now.gravity = event.values,
            }
            *now
        };
        // All sensors tell about the same moment, and this one is the last.
        if event.handle as usize == sensors::ALL.len()
            && let Some(web) = self.web.upgrade()
        {
            for page in web.open_views().iter().filter_map(|view| view.open_page()) {
                page.set_motion(motion);
            }
        }
    }
}
