//! The part of the computer that talks to the local network, with multicast DNS.

use std::sync::Arc;

use mdns_sd::{
    IfKind, Receiver, ServiceDaemon, ServiceEvent, ServiceInfo, TxtProperty, instance_name_unescaped,
};

use super::{Attribute, News, Service};

/// The domain of multicast DNS.
const DOMAIN: &str = ".local.";
/// Name of this device on the network. The network changes it when another device has it already.
const HOST: &str = "bareapk.local.";

/// A thread that asks and answers.
#[derive(Clone)]
pub(super) struct Daemon(ServiceDaemon);

/// What a search finds. It ends with the search.
pub(super) struct Events(Receiver<ServiceEvent>);

impl Iterator for Events {
    type Item = News;

    fn next(&mut self) -> Option<News> {
        loop {
            match self.0.recv().ok()? {
                ServiceEvent::ServiceFound(_, name) => {
                    return Some(News::Found(instance_name_unescaped(&name)));
                }
                ServiceEvent::ServiceResolved(found) => {
                    let attribute = |one: &TxtProperty| (one.key().to_owned(), one.val().map(<[u8]>::to_vec));
                    return Some(News::Resolved(Arc::new(Service {
                        name: instance_name_unescaped(&found.fullname),
                        port: found.port,
                        addresses: found.addresses.iter().map(|a| a.to_ip_addr()).collect(),
                        attributes: found.txt_properties.iter().map(attribute).collect(),
                    })));
                }
                ServiceEvent::ServiceRemoved(_, name) => {
                    return Some(News::Lost(instance_name_unescaped(&name)));
                }
                _ => {}
            }
        }
    }
}

impl Daemon {
    pub fn start() -> Result<Self, String> {
        let new = ServiceDaemon::new().map_err(|e| e.to_string())?;
        // Another session on this computer is found without a network too.
        let _ = new.enable_interface(IfKind::LoopbackV4);
        Ok(Self(new))
    }

    /// Tells other devices that the services of the app are gone, and ends the thread and all searches.
    pub fn end(&self) {
        let _ = self.0.shutdown();
    }

    /// Searches for services of a type.
    pub fn search(&self, kind: &str) -> Option<Events> {
        self.0.browse(&format!("{kind}{DOMAIN}")).ok().map(Events)
    }

    pub fn stop_search(&self, kind: &str) {
        // A search that is gone already has the same end.
        let _ = self.0.stop_browse(&format!("{kind}{DOMAIN}"));
    }

    /// Offers a service to other devices. Gives its name for [`take_back`](Self::take_back).
    pub fn offer(
        &self,
        name: &str,
        kind: &str,
        port: u16,
        attributes: Vec<Attribute>,
    ) -> Result<String, String> {
        let property = |(key, value): Attribute| match value {
            Some(bytes) => TxtProperty::from((key, bytes)),
            None => TxtProperty::from(key.as_str()),
        };
        let attributes: Vec<TxtProperty> = attributes.into_iter().map(property).collect();
        let made = ServiceInfo::new(&format!("{kind}{DOMAIN}"), name, HOST, (), port, attributes);
        let made = made.map_err(|e| e.to_string())?.enable_addr_auto();
        let full = made.get_fullname().to_owned();
        self.0.register(made).map_err(|e| e.to_string())?;
        Ok(full)
    }

    pub fn take_back(&self, full: &str) -> bool {
        self.0.unregister(full).is_ok()
    }
}
