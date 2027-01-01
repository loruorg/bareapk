//! Parts of the app that want a process of their own and do not get it. They run in the process that asks for them.

use bareapk_vm::{Env, Ref, Thrown};

use crate::java;
use crate::processes;
use crate::session::session;

/// `ServiceInfo.FLAG_ISOLATED_PROCESS`.
const ISOLATED: i32 = 0x2;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Service,
    Receiver,
    Provider,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Receiver => "receiver",
            Self::Provider => "provider",
        }
    }
}

/// Says once in the log that a part runs in the present process, although its manifest gives it another one. It shares static
/// fields with the app then, and a crash of the one ends both. `info` is its `ComponentInfo`.
pub(crate) fn note(env: &Env, part: Part, info: Ref) -> Result<(), Thrown> {
    let session = session(env);
    if part == Part::Service && processes::is_isolated(&session) {
        return Ok(());
    }
    let wanted = java::text_field(env, info, "processName")?.unwrap_or_default();
    let is_isolated = part == Part::Service && env.field::<i32>(info, "flags")? & ISOLATED != 0;
    if !is_isolated && (wanted.is_empty() || session.runs(&wanted)) {
        return Ok(());
    }
    let class = java::text_field(env, info, "name")?.unwrap_or_default();
    let what = if is_isolated { "isolated process".to_owned() } else { format!("process {wanted}") };
    let text = format!("{what} for the {} {class}, which runs in {}", part.name(), session.process);
    env.vm().note_missing(&text);
    Ok(())
}
