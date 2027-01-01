//! A build that does not talk to the local network. Searches of an app find nothing and its offers fail, as on a device
//! without a network.

use std::convert::Infallible;

use super::{Attribute, News};

#[derive(Clone)]
pub(super) struct Daemon(Infallible);

impl Daemon {
    pub fn start() -> Result<Self, String> {
        Err("this build of BareAPK does not talk to the local network".into())
    }

    pub fn end(&self) {
        match self.0 {}
    }

    pub fn search(&self, _: &str) -> Option<std::vec::IntoIter<News>> {
        match self.0 {}
    }

    pub fn stop_search(&self, _: &str) {
        match self.0 {}
    }

    pub fn offer(&self, _: &str, _: &str, _: u16, _: Vec<Attribute>) -> Result<String, String> {
        match self.0 {}
    }

    pub fn take_back(&self, _: &str) -> bool {
        match self.0 {}
    }
}
