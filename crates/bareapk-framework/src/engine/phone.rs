//! The phone that the app sees, for a controller.

use bareapk_control::{Failure, Reply};
use serde_json::Value;

use super::Runtime;
use crate::phone;

impl Runtime {
    /// Changes the phone. All values are checked first, and then the app hears of it.
    pub(super) fn set_phone(&self, json: &Value) -> Result<Reply, Failure> {
        let change = self.session.device.change_phone(json)?;
        if !change.paths.is_empty() {
            self.vm.os().set_hardware(self.session.device.store.clone());
            self.on_main(move |env| {
                phone::heard(env, &change)?;
                phone::announce(env, &change)
            })?;
            self.show_bars();
        }
        Ok(Reply::Done)
    }

    pub(super) fn phone(&self) -> Result<Reply, Failure> {
        let device = phone::seen(&self.vm, &self.session).to_json()?;
        Ok(Reply::Device {
            device,
            not_supported: phone::not_supported(&self.vm, &self.session.device.phone())?,
        })
    }
}
