//! `libvulkan.so`: the Vulkan of the computer for 64-bit apps. Without one, it answers as the library of a device without a driver,
//! and engines go on with OpenGL ES.
//!
//! Nothing of the computer is opened before the app calls its first function.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use bareapk_apk::manifest::Manifest;
use bareapk_apk::native;
use bareapk_apk::zip::Archive;
use bareapk_control::LogLevel;
use bareapk_gl::blocks::{Compressed, unpack};
use bareapk_native::{Abi, Exit, HostLibrary, Thread, user};
use bareapk_os::Os;
use bareapk_vm::Vm;
use bareapk_vulkan::{Arguments, Blocks, Connections, Function, Vulkan};
use parking_lot::Mutex;

use super::{Guest, text, window};
use crate::app::InstalledApp;
use crate::drawing::{self, NoVulkan};
use crate::screen::Picture;
use crate::session::{self, Session};

pub(super) const LIBRARY: &str = "libvulkan.so";
const VERSION_1_0: u32 = 1 << 22;
const INITIALIZATION_FAILED: u64 = -3i32 as u32 as u64;

/// The functions that exist without an instance, also when the platform folder has no library of its own.
const GLOBAL: [&str; 7] = [
    "vkCreateInstance",
    "vkEnumerateInstanceExtensionProperties",
    "vkEnumerateInstanceLayerProperties",
    "vkEnumerateInstanceVersion",
    "vkEnumeratePhysicalDevices",
    "vkGetDeviceProcAddr",
    "vkGetInstanceProcAddr",
];

/// No library of the platform has more functions of Vulkan.
const MOST_NAMES: usize = 1 << 10;

/// How long the end of a process waits for the last work of the card.
const FAREWELL: Duration = Duration::from_secs(2);

/// What the app has of Vulkan. Its first call makes it.
pub(super) type Known = OnceLock<Arc<State>>;

pub(super) struct State {
    session: Weak<Session>,
    /// Why there is no Vulkan, or no card.
    reason: NoVulkan,
    /// None without a Vulkan on the computer.
    vulkan: Option<Arc<Vulkan>>,
    /// Functions that the library exports, by their place in it, as far as somebody has called them.
    exported: Box<[OnceLock<Function>]>,
    /// Addresses for guest code, by the names that it has asked for.
    addresses: Mutex<HashMap<String, u64>>,
}

/// A window of the app, for the pictures of a swapchain.
struct Shown {
    window: Arc<window::Window>,
    os: Arc<Os>,
}

impl bareapk_vulkan::Window for Shown {
    fn size(&self) -> (u32, u32) {
        let (width, height) = self.window.size();
        (width.max(1) as u32, height.max(1) as u32)
    }

    fn show(&self, width: u32, height: u32, stride: usize, pixels: &[u8]) {
        // Whatever an app leaves in the alpha, nothing lies behind its window.
        let row = |(to, from): (&mut [u8], &[u8])| {
            for (to, from) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0) {
                *to = [from[0], from[1], from[2], 255];
            }
        };
        let size = width as usize * 4;
        let copy = |to: &mut [u8]| to.chunks_mut(size).zip(pixels.chunks(stride)).for_each(row);
        if self.window.target.size() == (width as i32, height as i32) {
            self.window.target.present_filled(width, height, copy);
            return;
        }
        let mut own = vec![0; size * height as usize];
        copy(&mut own);
        self.window.present(Picture { width, height, pixels: own });
    }

    fn pace(&self) {
        let target = &self.window.target;
        target.queue_buffer(&self.os);
        target.wait_for_buffer(&self.os);
    }
}

/// Pixels from the blocks of a picture.
fn unpacked(blocks: Blocks, width: usize, height: usize, bytes: &[u8], srgb: bool) -> Vec<u8> {
    let kind = match blocks {
        Blocks::Etc2Rgb => Compressed::Etc2Rgb,
        Blocks::Etc2RgbA1 => Compressed::Etc2RgbA1,
        Blocks::Etc2Rgba => Compressed::Etc2Rgba,
        Blocks::EacR(false) => Compressed::EacR,
        Blocks::EacR(true) => Compressed::EacRSigned,
        Blocks::EacRg(false) => Compressed::EacRg,
        Blocks::EacRg(true) => Compressed::EacRgSigned,
        Blocks::Astc(width, height) => Compressed::Astc(width, height),
    };
    unpack(kind, width, height, bytes, srgb, false)
}

/// A Vulkan that runs on the processor is none for an app, but tests on a computer without a card name it.
fn takes_software() -> bool {
    std::env::var("BAREAPK_GL").is_ok_and(|wish| wish == "vulkan")
}

/// Why an app does not get the Vulkan of the computer, if that depends on the app. One with 32 bits has other structures.
fn refusal(session: &Session, is_wide: bool) -> Option<NoVulkan> {
    if !is_wide {
        return Some(NoVulkan::Narrow);
    }
    if session.options.software_graphics {
        return Some(NoVulkan::Software);
    }
    let needs = || takes_software() || is_required(&session.app.manifest) || has_only_vulkan(&session.app);
    (!needs()).then_some(NoVulkan::OtherWay)
}

/// Whether the manifest says that the app runs only with Vulkan.
pub(crate) fn is_required(manifest: &Manifest) -> bool {
    let names = |name: &String| name.starts_with("android.hardware.vulkan.");
    manifest.features.iter().any(|f| f.required && f.name.as_ref().is_some_and(names))
}

/// Whether the machine code of an app draws with Vulkan and knows no other way. Most apps have machine code for other things, such
/// as a database. Engines that also know OpenGL ES take Vulkan where they find it, and that needs the driver of the card and its
/// memory from the first picture on, also for an app that draws little.
fn has_only_vulkan(app: &InstalledApp) -> bool {
    let Some(abi) = app.abi.as_deref() else { return false };
    let mut known = Ways::default();
    for archive in app.apks.iter().filter_map(|apk| Archive::open(&apk.file).ok()) {
        for library in native::libraries(&archive, abi) {
            if let Ok(code) = archive.read(&library.entry) {
                known.add(&code);
            }
            if known.gl {
                return false;
            }
        }
    }
    known.vulkan
}

/// The ways to draw that machine code names.
#[derive(Default)]
struct Ways {
    gl: bool,
    vulkan: bool,
}

impl Ways {
    fn add(&mut self, code: &[u8]) {
        let knows =
            |words: &[&str]| words.iter().any(|word| memchr::memmem::find(code, word.as_bytes()).is_some());
        self.gl |= knows(&["libGLES", "libEGL.so", "eglGetDisplay"]);
        self.vulkan |= knows(&["libvulkan", "vkGetInstanceProcAddr"]);
    }
}

/// Notes that an app that requires Vulkan reads in the list of features that there is none. Some engines give up then.
pub(crate) fn note_missing(session: &Arc<Session>) {
    let reason = refusal(session, is_wide(session)).unwrap_or(NoVulkan::NoDriver);
    drawing::note_vulkan(session, reason);
}

fn is_wide(session: &Session) -> bool {
    session.app.abi.as_deref().and_then(Abi::from_name).unwrap_or_default().is_wide()
}

/// The version of Vulkan that an app sees on the best card, without what is behind the second point. Nothing stays open.
pub(crate) fn version(session: &Session) -> Option<u32> {
    if refusal(session, is_wide(session)).is_some() {
        return None;
    }
    let version = bareapk_vulkan::version_of_cards(session.options.vulkan.as_deref(), takes_software())?;
    let phone = crate::phone::graphics::vulkan(&session.device).unwrap_or_default();
    let version = phone.version_with(version);
    Some(version >> 12 << 12)
}

impl State {
    fn new(vm: &Vm, guest: &Weak<Guest>, is_wide: bool) -> Self {
        let session = session::of(vm);
        let refused = session.as_ref().and_then(|s| refusal(s, is_wide));
        let reason = refused.unwrap_or(NoVulkan::NoDriver);
        let own = session.as_ref().map(Arc::downgrade).unwrap_or_default();
        let asker = own.clone();
        let vulkan = session.filter(|_| refused.is_none()).and_then(|session| {
            let (guest, log) = (guest.clone(), session.log.clone());
            let windows = move |name: u64| {
                let guest = guest.upgrade()?;
                let (window, os) = (guest.window(name)?, guest.vm()?.os().clone());
                Some(Arc::new(Shown { window, os }) as Arc<dyn bareapk_vulkan::Window>)
            };
            let missing = move |what: &str| {
                log.write(0, LogLevel::Warn, "BareAPK".into(), format!("missing: {what}, in Vulkan"));
            };
            let app = Connections {
                windows: Box::new(windows),
                unpack: unpacked,
                missing: Box::new(missing),
                no_card: Box::new(move || note(&asker, NoVulkan::NoDriver)),
                names: crate::phone::graphics::vulkan(&session.device),
            };
            Vulkan::open(session.options.vulkan.as_deref(), takes_software(), app).map(Arc::new)
        });
        let exported = (0..MOST_NAMES).map(|_| OnceLock::new()).collect();
        Self { session: own, reason, vulkan, exported, addresses: Mutex::default() }
    }

    /// The function with a name, and the place of the name in the library.
    fn exported(&self, place: usize, name: &str) -> Option<Function> {
        let find = || self.vulkan.as_ref()?.find(name);
        let Some(cell) = self.exported.get(place) else { return find() };
        // An app can call a function too early. Later it is there.
        cell.get().copied().or_else(|| find().map(|f| *cell.get_or_init(|| f)))
    }
}

/// Notes that the app has found no card. Some engines give up at the list of extensions, so each question counts.
fn note(session: &Weak<Session>, reason: NoVulkan) {
    if let Some(session) = session.upgrade() {
        drawing::note_vulkan(&session, reason);
    }
}

/// The process has ended, and the app cannot give back what it has of the card. Its driver must not go on for it, because the
/// memory of the process goes next.
pub(super) fn end(known: &Known) {
    let Some(state) = known.get() else { return };
    if state.vulkan.as_ref().is_some_and(|v| !v.end(FAREWELL))
        && let Some(session) = state.session.upgrade()
    {
        session.log_error("BareAPK", "the graphics card still works for a process of the app that has ended");
    }
}

/// Calls a function of Vulkan with the arguments of the thread.
fn call(vulkan: &Vulkan, function: &Function, t: &mut Thread) {
    let mut a = Arguments::default();
    let mut from = t.arguments();
    let whole = if function.floats() == 0 { a.numbers.len() } else { 1 };
    // The last ones are not there for most functions. Behind the end of the stack is nothing to read.
    a.numbers[..whole].iter_mut().for_each(|n| *n = from.integer().unwrap_or(0));
    a.floats[..function.floats()]
        .iter_mut()
        .for_each(|f| *f = f32::from_bits(from.float().unwrap_or(0) as u32));
    // SAFETY: the memory of a 64-bit app is that of this program. An app that breaks the rules of Vulkan ends here as it does in the
    // driver of a phone.
    let result = unsafe { vulkan.call(function, &a) };
    t.give(result);
}

/// `vkGetInstanceProcAddr` and `vkGetDeviceProcAddr`
fn address(state: &Arc<State>, t: &Thread) -> u64 {
    let Some(name) = text(t.argument(1)) else { return 0 };
    if t.argument(0) == 0 && !GLOBAL.contains(&name.as_str()) {
        return 0;
    }
    if let Some(known) = state.addresses.lock().get(&name) {
        return *known;
    }
    let is_address = matches!(name.as_str(), "vkGetInstanceProcAddr" | "vkGetDeviceProcAddr");
    let own = Arc::downgrade(state);
    let found = state.vulkan.as_ref().and_then(|v| v.find(&name));
    let made = match found {
        Some(function) if !is_address => t.process().add_function(Box::new(move |t| {
            let state = own.upgrade();
            match state.as_ref().and_then(|s| s.vulkan.as_deref()) {
                Some(vulkan) => call(vulkan, &function, t),
                None => t.give(0),
            }
            Ok(())
        })),
        // The answers of a device without a driver.
        _ if is_address || state.vulkan.is_none() && GLOBAL.contains(&name.as_str()) => {
            let of = name.clone();
            t.process().add_function(Box::new(move |t| {
                let Some(state) = own.upgrade() else { return Ok(()) };
                run(&state, usize::MAX, &of, t);
                Ok(())
            }))
        }
        // Engines ask for many names that they can live without.
        _ => return 0,
    };
    let Ok(made) = made else { return 0 };
    state.addresses.lock().insert(name, made);
    made
}

/// Runs a function by its name. False when nobody has it.
fn run(state: &Arc<State>, place: usize, name: &str, t: &mut Thread) -> bool {
    if matches!(name, "vkGetInstanceProcAddr" | "vkGetDeviceProcAddr") {
        let found = address(state, t);
        t.give(found);
        return true;
    }
    if let Some(vulkan) = &state.vulkan {
        let Some(function) = state.exported(place, name) else { return false };
        call(vulkan, &function, t);
        return true;
    }
    match name {
        "vkEnumerateInstanceVersion" => {
            let _ = user::write(t.argument(0), VERSION_1_0);
            t.give(0);
        }
        _ if GLOBAL.contains(&name) => {
            note(&state.session, state.reason);
            t.give(INITIALIZATION_FAILED);
        }
        _ => return false,
    }
    true
}

/// The library, whose code is made at the first call.
pub(super) fn library(vm: &Arc<Vm>, guest: &Arc<Guest>) -> HostLibrary {
    let (runtime, guest) = (Arc::downgrade(vm), Arc::downgrade(guest));
    let library = HostLibrary::new(LIBRARY).names(GLOBAL.map(str::to_owned));
    library.rest(move |t, place, name| -> Result<bool, Exit> {
        let (Some(vm), Some(tables)) = (runtime.upgrade(), guest.upgrade()) else { return Ok(false) };
        let state = tables.vulkan.get_or_init(|| Arc::new(State::new(&vm, &guest, t.abi().is_wide())));
        Ok(run(state, place, name, t))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_code_names_its_ways_to_draw() {
        let of = |code: &[&[u8]]| {
            let mut known = Ways::default();
            code.iter().for_each(|code| known.add(code));
            (known.gl, known.vulkan)
        };
        assert_eq!(of(&[b"\0sqlite3_open\0liblog.so\0"]), (false, false));
        assert_eq!(of(&[b"\0libvulkan.so\0"]), (false, true));
        assert_eq!(of(&[b"\0vkGetInstanceProcAddr\0", b"\0libGLESv3.so\0"]), (true, true));
    }
}
