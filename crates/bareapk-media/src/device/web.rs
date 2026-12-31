//! A program on a web page has no loudspeaker of its own. Its host gives it one.

use std::sync::OnceLock;

use super::{Care, Device, Fill, NoDevice};

/// Opens a loudspeaker, as [`open`](super::open) does.
pub type Open = fn(u32, Fill) -> Result<Box<dyn Device>, NoDevice>;

static HOST: OnceLock<Open> = OnceLock::new();

/// Gives all sound of this program to the loudspeaker of its host. Only the first call counts.
pub fn provide(open: Open) {
    let _ = HOST.set(open);
}

/// The threads of a page all have the same priority, and the page itself hides what comes too late, so `Care` has no use here.
pub fn open(rate: u32, fill: Fill, _: Care) -> Result<Box<dyn Device>, NoDevice> {
    let open = HOST.get().ok_or_else(|| NoDevice("the host gives none".into()))?;
    open(rate, fill)
}
