//! The phone that the app sees, for a controller.

use bareapk_control::{Failure, FailureKind, Reply};
use serde_json::Value;

use super::Runtime;
use crate::phone;
use crate::services::{network, telephony};

impl Runtime {
    /// Changes the phone. All values are checked first, and then the app hears of it.
    pub(super) fn set_phone(&self, json: &Value) -> Result<Reply, Failure> {
        let before = self.session.device.phone();
        let change = self.session.device.change_phone(json)?;
        if !change.paths.is_empty() {
            if change.has("network") {
                // First the network, and then the app hears of it: an app that hangs must not keep the old one.
                self.renew_network()?;
            }
            telephony::write_properties(self.vm.os(), &before, &change.phone);
            self.vm.os().set_hardware(self.session.device.store.clone());
            self.on_main(move |env| {
                phone::heard(env, &change)?;
                phone::announce(env, &change)
            })?;
            self.show_bars();
        }
        Ok(Reply::Done)
    }

    /// Brings the network of the phone and that of the options to where programs and pages look for it.
    pub(super) fn renew_network(&self) -> Result<(), Failure> {
        let policy = network::policy(&self.session.network())?;
        network::change(&self.vm, &self.session.device.phone(), policy);
        crate::web::network_changed(&self.vm).map_err(|e| {
            let text = format!("web pages have no network, because the change failed: {e}");
            Failure::new(FailureKind::Internal, text)
        })
    }

    pub(super) fn phone(&self) -> Result<Reply, Failure> {
        let device = phone::seen(&self.vm, &self.session).to_json()?;
        Ok(Reply::Device {
            device,
            not_supported: phone::not_supported(&self.vm, &self.session.device.phone())?,
        })
    }
}
