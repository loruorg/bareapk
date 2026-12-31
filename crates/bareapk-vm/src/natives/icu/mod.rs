//! What the platform gets from ICU: characters, character sets, languages and regular expressions.

pub(crate) mod bundle;
pub(crate) mod chars;
mod charset;
pub(crate) mod convert;
pub(crate) mod data;
mod gb18030;
mod iso;
mod jis;
mod locale;
mod names;
pub(crate) mod props;
mod zones;

use crate::{Env, Registry, Thrown};
use convert::Aliases;
use data::Package;
use props::Props;

/// The opened ICU data of a runtime.
pub(crate) struct Icu {
    pub package: &'static Package,
    pub props: Props,
    pub aliases: Aliases,
}

pub(super) fn register(reg: &mut Registry) {
    chars::register(reg);
    charset::register(reg);
    locale::register(reg);
    zones::register(reg);
}

/// The ICU data, opened when it is first used.
#[inline]
pub(crate) fn icu(env: &Env) -> Result<&'static Icu, Thrown> {
    let opened = env.vm().icu.get_or_init(|| open(env).map(|icu| env.vm().keep(icu)));
    match opened {
        Ok(icu) => Ok(icu),
        Err(text) => Err(env.throw("java/lang/InternalError", text)),
    }
}

fn open(env: &Env) -> Result<Icu, String> {
    let folder = env.vm().image().join("icu");
    let package = Package::open(&folder).map_err(|e| format!("cannot use the ICU data: {e}"))?;
    let package = env.vm().keep(package);
    let props = Props::load(package).ok_or("the ICU data has no properties of characters")?;
    let aliases = Aliases::load(package).ok_or("the ICU data has no names of character sets")?;
    Ok(Icu { package, props, aliases })
}
