//! Circles around places. An intent goes out when the device enters or leaves one.

use std::sync::Arc;

use bareapk_os::abi::CLOCK_BOOTTIME;
use bareapk_vm::{Env, Global, Ref, Thrown};

use super::{Locations, Position};

pub(super) struct Fence {
    center: Position,
    radius: f64,
    /// Milliseconds since the start of the device.
    ends: i64,
    /// `PendingIntent`.
    intent: Arc<Global>,
    is_inside: bool,
}

impl Fence {
    /// If the device has crossed the line. Outside is where it was before the first look.
    fn cross(&mut self, position: &Position) -> bool {
        let is_inside = self.center.distance(position) <= self.radius;
        std::mem::replace(&mut self.is_inside, is_inside) != is_inside
    }
}

impl Locations {
    pub(super) fn add_fence(&self, env: &Env, fence: Ref, intent: Ref) -> Result<(), Thrown> {
        self.check_receiver(env)?;
        let number = |name: &str| env.call::<f64>(fence, name, "()D", ());
        let center = Position {
            latitude: number("getLatitude")?,
            longitude: number("getLongitude")?,
            altitude: 0.0,
            accuracy: 0.0,
        };
        let radius: f32 = env.call(fence, "getRadius", "()F", ())?;
        let ends: i64 = env.call(fence, "getExpirationRealtimeMs", "()J", ())?;
        let intent = Arc::new(env.global(intent));
        let new = Fence { center, radius: radius.into(), ends, intent, is_inside: false };
        // One intent can stand for many places, but only once for each.
        self.remove_fences(env, new.intent.get(env), |old| {
            old.center == new.center && old.radius == new.radius
        })?;
        self.state.lock().fences.push(new);
        self.look_at_fences(env)
    }

    /// Forgets the places of an intent that `is_meant` names.
    pub(super) fn remove_fences(
        &self,
        env: &Env,
        intent: Ref,
        is_meant: impl Fn(&Fence) -> bool,
    ) -> Result<(), Thrown> {
        let known: Vec<Arc<Global>> =
            self.state.lock().fences.iter().filter(|f| is_meant(f)).map(|f| f.intent.clone()).collect();
        for one in known {
            // An intent is another object each time, and its class knows which ones are equal.
            if env.call::<bool>(one.get(env), "equals", "(Ljava/lang/Object;)Z", (intent,))? {
                self.state.lock().fences.retain(|f| !(Arc::ptr_eq(&f.intent, &one) && is_meant(f)));
            }
        }
        Ok(())
    }

    /// Tells about each line that lies between the last position and this one.
    pub(super) fn look_at_fences(&self, env: &Env) -> Result<(), Thrown> {
        let Some(position) = self.position() else { return Ok(()) };
        let now = env.vm().os().clock_gettime(CLOCK_BOOTTIME).unwrap_or_default() / 1_000_000;
        let crossed: Vec<(Arc<Global>, bool)> = {
            let mut state = self.state.lock();
            state.fences.retain(|f| f.ends > now);
            let crossed = state.fences.iter_mut().filter_map(|f| {
                let has_crossed = f.cross(&position);
                has_crossed.then(|| (f.intent.clone(), f.is_inside))
            });
            crossed.collect()
        };
        for (intent, entering) in crossed {
            super::send(env, intent.get(env), |extras| {
                let types = "(Ljava/lang/String;Z)Landroid/content/Intent;";
                // `LocationManager.KEY_PROXIMITY_ENTERING`.
                env.call::<Ref>(extras, "putExtra", types, (env.new_string("entering")?, entering)).map(drop)
            })?;
        }
        Ok(())
    }
}
