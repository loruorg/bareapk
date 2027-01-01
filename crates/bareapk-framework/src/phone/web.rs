//! What web pages see. Most of it comes from the other parts, so that a page says the same as the rest of the phone.

use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_vm::Vm;

use super::Part;
use crate::session::Session;

pub(super) const WEB: Part = Part { works: &["web"], fill, ..Part::new("web") };

fn fill(vm: &Arc<Vm>, _: &Session, phone: &mut Phone) {
    // Only an app with pages has names for them.
    if let Some((agent, version)) = crate::web::names(vm) {
        phone.web.user_agent.get_or_insert(agent);
        phone.web.browser_version.get_or_insert(version);
    }
}

/// The card with each value that the app sees. `None` without a phone.
#[cfg(feature = "pages")]
pub(crate) fn card(vm: &Arc<Vm>, session: &Session) -> Option<bareapk_control::phone::Graphics> {
    let mut phone = (*session.device.phone()).clone();
    (phone != Phone::default()).then(|| {
        (super::graphics::GRAPHICS.fill)(vm, session, &mut phone);
        phone.graphics
    })
}
