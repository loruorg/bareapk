//! `libvulkan.so` of a device without a graphics driver for Vulkan. Engines ask it first, and then go on with OpenGL ES.

use bareapk_native::{Thread, user};

use super::{Answer, Guest, Library, text};
use crate::{drawing, session};

const LIBRARY: &str = "libvulkan.so";
const VERSION_1_0: u32 = 1 << 22;
const INITIALIZATION_FAILED: u64 = -3i32 as u32 as u64;

/// The functions that exist without an instance.
const GLOBAL: [&str; 5] = [
    "vkCreateInstance",
    "vkEnumerateInstanceExtensionProperties",
    "vkEnumerateInstanceLayerProperties",
    "vkEnumerateInstanceVersion",
    "vkGetInstanceProcAddr",
];

fn address(_: &Guest, t: &mut Thread) -> Answer {
    let name = text(t.argument(1)).unwrap_or_default();
    // Nobody has an instance or a device.
    let known = t.argument(0) == 0 && GLOBAL.contains(&name.as_str());
    Ok(known.then(|| t.process().host_function(LIBRARY, &name)).flatten().unwrap_or(0))
}

/// The answer of the loader when no driver is there. Some engines give up at the list of extensions, so each question counts.
fn fail(g: &Guest, _: &mut Thread) -> Answer {
    if let Some(session) = g.vm().and_then(|vm| session::of(&vm)) {
        drawing::note_vulkan(&session);
    }
    Ok(INITIALIZATION_FAILED)
}

fn version(_: &Guest, t: &mut Thread) -> Answer {
    let _ = user::write(t.argument(0), VERSION_1_0);
    Ok(0)
}

pub(super) fn register(library: Library) -> Library {
    library.functions(&[
        ("vkGetInstanceProcAddr", address),
        ("vkGetDeviceProcAddr", |_, _| Ok(0)),
        ("vkCreateInstance", fail),
        ("vkEnumerateInstanceExtensionProperties", fail),
        ("vkEnumerateInstanceLayerProperties", fail),
        ("vkEnumerateInstanceVersion", version),
    ])
}
