//! Service workers: programs that pages leave in the browser. Their requests belong to no page, so the embedder is asked for
//! all of them at once.

use std::sync::Arc;

use serde_json::json;
use serde_json::value::RawValue;

use super::Link;
use super::page::Place;
use super::requests::asked;
use crate::page::{Decision, Reply, Request};

/// Answers the requests of service workers. The reply can come later and from another thread.
pub type ServiceLoad = Arc<dyn Fn(Request, Reply<Decision>) + Send + Sync>;

impl Link {
    /// Prepares a worker, which waits until it may run.
    pub(super) fn service_begins(self: &Arc<Self>, session: String) {
        self.services.lock().insert(session.clone());
        let place = self.service(&session);
        place.send("Fetch.enable", json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] }));
        place.send("Runtime.runIfWaitingForDebugger", json!({}));
    }

    fn service(self: &Arc<Self>, session: &str) -> Place {
        Place { link: self.clone(), session: session.to_owned(), target: String::new() }
    }

    /// Whether an event is one of a worker. All of those end here. `session` is empty for the browser itself, which tells
    /// about the first script of a worker, because that one is loaded before the worker exists.
    pub(super) fn service_event(self: &Arc<Self>, session: &str, method: &str, params: &RawValue) -> bool {
        let is_request = method == "Fetch.requestPaused";
        if !(self.services.lock().contains(session) || session.is_empty() && is_request) {
            return false;
        }
        if is_request {
            let load = self.host.upgrade().and_then(|host| host.service_load.lock().clone());
            asked(self.service(session), params, load);
        }
        true
    }
}
