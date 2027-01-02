//! Fonts, `Paint`, measured text and line breaks, over the text part of `bareapk-gfx`.

mod breaks;
mod characters;
mod fonts;
mod measure;
mod metrics;
mod old_family;
mod paint;
mod shaper;
mod typeface;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use bareapk_gfx::text::{BreakRules, HostFonts, LocaleList, SystemFonts, Typeface};
use bareapk_vm::{Env, Ref, Registry, Text, Thrown, Vm};
use parking_lot::{Mutex, RwLock};

pub(crate) use breaks::MeasuredPeer;
pub(crate) use fonts::FontPeer;
pub(crate) use paint::PaintPeer;
pub(crate) use typeface::{TypefacePeer, system_map};

/// Where the platform keeps its fonts, as an app names it.
const FONTS: &str = "/system/fonts/";

/// What all text of a session shares.
#[derive(Debug)]
pub(crate) struct Shared {
    image: PathBuf,
    /// `Typeface.DEFAULT`, once the platform has set it.
    default: RwLock<Option<Arc<Typeface>>>,
    /// The typefaces that the platform lists.
    fonts: OnceLock<Option<Arc<SystemFonts>>>,
    rules: OnceLock<Arc<BreakRules>>,
    host: OnceLock<Arc<HostFonts>>,
    /// Lists that paints got, by their numbers.
    locales: Mutex<HashMap<u32, Arc<LocaleList>>>,
}

pub(crate) fn shared(env: &Env) -> Arc<Shared> {
    of(env.vm())
}

/// Reads the list of fonts before the platform asks for it. Any thread can do that.
pub(crate) fn prepare(vm: &Vm) {
    of(vm).all_fonts();
}

pub(crate) fn of(vm: &Vm) -> Arc<Shared> {
    vm.extension_or(|| Shared {
        image: vm.image().to_owned(),
        default: RwLock::default(),
        fonts: OnceLock::new(),
        rules: OnceLock::new(),
        host: OnceLock::new(),
        locales: Mutex::default(),
    })
}

/// Drops what the next text reads again.
pub(crate) fn release_memory(vm: &Vm) {
    if let Some(rules) = vm.known_extension::<Shared>().as_ref().and_then(|shared| shared.rules.get()) {
        rules.release_memory();
    }
}

/// Finished layouts keep their fonts, and all processes have one store for them. What the others still show, they lay out again.
impl Drop for Shared {
    fn drop(&mut self) {
        bareapk_gfx::text::clear_cache();
    }
}

impl Shared {
    /// The typeface of a paint that has none of its own.
    fn default_typeface(&self) -> Option<Arc<Typeface>> {
        if let Some(set) = self.default.read().clone() {
            return Some(set);
        }
        Some(Arc::new(self.all_fonts()?.default_typeface().clone()))
    }

    /// The fonts that the platform lists. The first call reads the list, and opens none of the fonts.
    pub(crate) fn all_fonts(&self) -> Option<Arc<SystemFonts>> {
        let read = || SystemFonts::open(&self.image, Some(self.host_fonts())).ok().map(Arc::new);
        self.fonts.get_or_init(read).clone()
    }

    fn rules(&self) -> &BreakRules {
        self.shared_rules()
    }

    fn shared_rules(&self) -> &Arc<BreakRules> {
        self.rules.get_or_init(|| Arc::new(BreakRules::open(&self.image)))
    }

    /// Fonts and rules for line ends, for pages that are drawn here. None when the platform has no fonts.
    pub fn for_pages(&self) -> Option<(Arc<SystemFonts>, Arc<BreakRules>)> {
        Some((self.all_fonts()?, self.shared_rules().clone()))
    }

    /// Fonts of the computer, for characters that no other font has.
    fn host_fonts(&self) -> Arc<HostFonts> {
        self.host.get_or_init(HostFonts::system).clone()
    }

    /// The file of a font that belongs to the platform.
    fn font_file(&self, path: &str) -> Option<PathBuf> {
        let name = path.strip_prefix(FONTS).filter(|name| !name.contains(['/', '\\']))?;
        Some(self.image.join("fonts").join(name)).filter(|file| file.is_file())
    }

    /// The name that an app sees for the file of a font.
    pub(crate) fn device_path(&self, path: &str) -> String {
        match Path::new(path).strip_prefix(self.image.join("fonts")) {
            Ok(name) => format!("{FONTS}{}", name.display()),
            Err(_) => path.to_owned(),
        }
    }
}

/// The units `start..start + count` of a `char[]`.
pub(crate) fn chars(env: &Env, array: Ref, start: i32, count: i32) -> Result<Vec<u16>, Thrown> {
    Ok(env.array_range::<u16>(array, start, count)?.to_vec())
}

/// The units `start..start + count` of a `String`.
pub(crate) fn units(env: &Env, string: Ref, start: i32, count: i32) -> Result<Vec<u16>, Thrown> {
    if string.is_null() {
        return Err(env.throw_null("text"));
    }
    let text = env.text(string);
    let start = usize::try_from(start).ok();
    let range = start.zip(usize::try_from(count).ok()).and_then(|(s, c)| Some(s..s.checked_add(c)?));
    let found = range.and_then(|range| match text {
        Text::Narrow(t) => t.get(range).map(|t| t.iter().map(|c| u16::from(*c)).collect()),
        Text::Wide(t) => t.get(range).map(<[u16]>::to_vec),
    });
    found.ok_or_else(|| {
        env.throw("java/lang/StringIndexOutOfBoundsException", "the range is not inside of the text")
    })
}

fn out_of_bounds(env: &Env) -> Thrown {
    env.throw("java/lang/ArrayIndexOutOfBoundsException", "the range is not inside of the array")
}

pub(super) fn register(reg: &mut Registry) {
    breaks::register(reg);
    characters::register(reg);
    fonts::register(reg);
    measure::register(reg);
    metrics::register(reg);
    old_family::register(reg);
    paint::register(reg);
    shaper::register(reg);
    typeface::register(reg);
}
