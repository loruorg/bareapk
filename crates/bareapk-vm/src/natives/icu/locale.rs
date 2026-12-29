//! Languages, countries and their names.

use super::bundle::{Bundle, find_text};
use super::icu;
use crate::object::Ref;
use crate::{Env, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    let icu_version = |env: &Env| Ok::<_, Thrown>(version(env, "ICUVersion")?.unwrap_or_default());
    let unicode_version = |env: &Env| {
        let v = icu(env)?.props.version;
        Ok::<_, Thrown>(format!("{}.{}", v[0], v[1]))
    };
    let cldr_version = |env: &Env| {
        let p = &icu(env)?.package;
        let text = Bundle::open(p, "", "supplementalData").and_then(|b| b.root().get("cldrVersion")?.text());
        // At least two numbers, as ICU writes versions.
        Ok::<_, Thrown>(text.map(|t| if t.contains('.') { t } else { format!("{t}.0") }).unwrap_or_default())
    };
    let string = "()Ljava/lang/String;";
    reg.class("libcore/icu/ICU")
        .method("getIcuVersion", string, icu_version)
        .method("getUnicodeVersion", string, unicode_version)
        .method("getCldrVersion", string, cldr_version)
        .method("getDefaultLocale", string, |env: &Env| env.vm().default_locale())
        .method("getAvailableLocalesNative", "()[Ljava/lang/String;", |env: &Env| {
            let index = Bundle::open(&icu(env)?.package, "", "res_index");
            let names =
                index.and_then(|b| b.root().get("InstalledLocales")).into_iter().flat_map(|n| n.iter());
            let names: Vec<String> = names.map(|(k, _)| String::from_utf8_lossy(k).into_owned()).collect();
            env.new_string_array(&names)
        })
        .method("getISOLanguagesNative", "()[Ljava/lang/String;", |env: &Env| codes(env, "Languages", 2))
        .method("getISOCountriesNative", "()[Ljava/lang/String;", |env: &Env| codes(env, "Countries", 2))
        .method("getISO3Country", "(Ljava/lang/String;)Ljava/lang/String;", |env: &Env, tag: String| {
            iso3(env, "regions", &parts(&tag).2)
        })
        .method("getISO3Language", "(Ljava/lang/String;)Ljava/lang/String;", |env: &Env, tag: String| {
            iso3(env, "languages", &parts(&tag).0)
        })
        .method("getScript", "(Ljava/lang/String;)Ljava/lang/String;", |_: &Env, tag: String| parts(&tag).1);
    reg.class("com/android/icu/util/Icu4cMetadata")
        .method("getIcuVersion", string, icu_version)
        .method("getUnicodeVersion", string, unicode_version)
        .method("getCldrVersion", string, cldr_version)
        .method("getTzdbVersion", string, |env: &Env| {
            let text = std::fs::read(env.vm().image().join("tz/tz/tzdata")).unwrap_or_default();
            Ok::<_, Thrown>(String::from_utf8_lossy(text.get(6..11).unwrap_or(b"")).into_owned())
        });
    let two = "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;";
    reg.class("com/android/icu/util/LocaleNative")
        .method("setDefaultNative", "(Ljava/lang/String;)V", |env: &Env, tag: String| {
            env.vm().set_default_locale(tag)
        })
        .method("getDisplayLanguageNative", two, |env: &Env, of: String, by: String| {
            let code = parts(&of).0;
            display(env, &by, "lang/", "Languages", code)
        })
        .method("getDisplayCountryNative", two, |env: &Env, of: String, by: String| {
            let code = parts(&of).2;
            display(env, &by, "region/", "Countries", code)
        })
        .method("getDisplayScriptNative", two, |env: &Env, of: String, by: String| {
            let code = parts(&of).1;
            let alone = display(env, &by, "lang/", "Scripts%stand-alone", code.clone())?;
            if alone != code { Ok(alone) } else { display(env, &by, "lang/", "Scripts", code) }
        })
        .method("getDisplayVariantNative", two, |env: &Env, of: String, by: String| {
            let code = parts(&of).3.to_uppercase();
            display(env, &by, "lang/", "Variants", code)
        });
}

/// Language, script, country and variant of a tag such as `zh-Hant-TW`.
fn parts(tag: &str) -> (String, String, String, String) {
    let mut out = (String::new(), String::new(), String::new(), String::new());
    for (i, p) in tag.split(['-', '_']).enumerate() {
        match p.len() {
            _ if i == 0 => out.0 = p.to_ascii_lowercase(),
            // The part after a single letter says something else, such as the calendar.
            1 => break,
            4 if out.1.is_empty() && out.2.is_empty() && p.bytes().all(|b| b.is_ascii_alphabetic()) => {
                out.1 = p[..1].to_ascii_uppercase() + &p[1..].to_ascii_lowercase();
            }
            2 | 3 if out.2.is_empty() => out.2 = p.to_ascii_uppercase(),
            _ if !p.is_empty() => {
                if !out.3.is_empty() {
                    out.3.push('_');
                }
                out.3.push_str(p);
            }
            _ => {}
        }
    }
    out
}

fn version(env: &Env, key: &str) -> Result<Option<String>, Thrown> {
    let p = &icu(env)?.package;
    let full = Bundle::open(p, "", "icuver").and_then(|b| b.root().get(key)?.text());
    // "72.1.0.0" is shown as "72.1".
    let short = full.map(|t| t.splitn(3, '.').take(2).collect::<Vec<_>>().join("."));
    Ok(short.or_else(|| Some(p.major())))
}

fn display(env: &Env, by: &str, folder: &str, table: &str, code: String) -> Result<String, Thrown> {
    if code.is_empty() {
        return Ok(code);
    }
    let name = find_text(&icu(env)?.package, folder, by, &[table, &code]);
    // A code without a name stands for itself.
    Ok(name.unwrap_or(code))
}

/// Codes with two letters that English has names for.
fn codes(env: &Env, table: &str, len: usize) -> Result<Ref, Thrown> {
    let p = &icu(env)?.package;
    let folder = if table == "Countries" { "region/" } else { "lang/" };
    let bundle = Bundle::open(p, folder, "en").and_then(|b| b.root().get(table));
    let keys = bundle.into_iter().flat_map(|t| t.iter()).map(|(k, _)| k);
    // Regions such as the European Union and the codes for "unknown" are no countries.
    let is_code =
        |k: &&[u8]| k.len() == len && !matches!(*k, b"EU" | b"EZ" | b"UN" | b"XA" | b"XB" | b"ZZ" | b"QO");
    let names: Vec<String> = keys.filter(is_code).map(|k| String::from_utf8_lossy(k).into_owned()).collect();
    env.new_string_array(&names)
}

/// The code with three letters. Java throws an exception for an empty answer where it must.
fn iso3(env: &Env, table: &str, code: &str) -> Result<String, Thrown> {
    if code.len() != 2 {
        return Ok(if code.len() == 3 { code.to_string() } else { String::new() });
    }
    let list = if table == "regions" { super::iso::COUNTRIES } else { super::iso::LANGUAGES };
    let _ = env;
    Ok(list.split(' ').find(|e| e.starts_with(code)).map_or(String::new(), |e| e[2..].to_string()))
}
