//! Which files of the platform go into the folder, and where.

use std::collections::BTreeSet;

use crate::Result;
use crate::fs::Kind;
use crate::package::Abi;
use crate::tree::Tree;

/// One file to copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Copy {
    pub from: String,
    pub to: String,
}

/// A folder of the platform whose files are copied by the ending of their names.
struct Rule {
    from: &'static str,
    /// Empty for all files.
    endings: &'static [&'static str],
    to: &'static str,
}

const PARTITIONS: &[Rule] = &[
    Rule { from: "/system/fonts", endings: &[".ttf", ".otf", ".ttc"], to: "fonts" },
    Rule { from: "/product/fonts", endings: &[".ttf", ".otf", ".ttc"], to: "fonts" },
    Rule { from: "/system/usr/hyphen-data", endings: &[".hyb", ".txt"], to: "hyphen" },
    Rule { from: "/system/usr/keychars", endings: &[".kcm"], to: "input/keychars" },
    Rule { from: "/system/usr/keylayout", endings: &[".kl"], to: "input/keylayout" },
    Rule { from: "/system/etc/permissions", endings: &[".xml"], to: "etc/permissions" },
    Rule { from: "/system_ext/etc/permissions", endings: &[".xml"], to: "etc/permissions" },
    Rule { from: "/product/etc/permissions", endings: &[".xml"], to: "etc/permissions" },
    Rule { from: "/system/etc/sysconfig", endings: &[".xml"], to: "etc/sysconfig" },
    Rule { from: "/system/etc/compatconfig", endings: &[".xml"], to: "etc/compatconfig" },
    Rule { from: "/system/etc/security/cacerts", endings: &[], to: "etc/security/cacerts" },
];

const FILES: &[(&str, &str)] = &[
    ("/system/build.prop", "etc/build.prop"),
    ("/system/etc/fonts.xml", "etc/fonts.xml"),
    ("/system/etc/font_fallback.xml", "etc/font_fallback.xml"),
    ("/product/etc/fonts_customization.xml", "etc/fonts_customization.xml"),
    ("/system/etc/public.libraries.txt", "etc/public.libraries.txt"),
    ("/system/framework/framework-res.apk", "framework-res.apk"),
    // Android 11 and older have the time zones here too, for devices without the module.
    ("/system/usr/share/zoneinfo/tzdata", "tz/tz/tzdata"),
];

/// Below `/apex/<name>`. Where a module and a partition have the same file, the module wins, as on a device.
const MODULES: &[Rule] = &[
    Rule { from: "etc/icu", endings: &[".dat"], to: "" },
    Rule { from: "etc/tz", endings: &["tzdata", "tz_version", ".xml"], to: "tz/tz" },
    Rule { from: "etc/compatconfig", endings: &[".xml"], to: "etc/compatconfig" },
    Rule { from: "cacerts", endings: &[], to: "etc/security/cacerts" },
    Rule { from: "etc/security/cacerts", endings: &[], to: "etc/security/cacerts" },
];

/// Libraries that are not public but that public ones or apps need.
const LIBRARIES: &[&str] = &["libc++.so", "libdl_android.so", "libandroidicu.so", "libicu.so"];

fn add_rule(tree: &Tree, from: &str, rule: &Rule, to: &str, out: &mut Vec<Copy>) -> Result<()> {
    let names = match tree.list(from) {
        Ok(names) => names,
        Err(error) if error.is_missing() => return Ok(()),
        Err(error) => return Err(error),
    };
    for (name, kind) in names {
        let wanted = rule.endings.is_empty() || rule.endings.iter().any(|e| name.ends_with(e));
        if wanted && matches!(kind, Kind::File | Kind::Symlink) {
            out.push(Copy { from: format!("{from}/{name}"), to: format!("{to}/{name}") });
        }
    }
    Ok(())
}

/// Files of the partitions, without libraries and DEX files.
pub(crate) fn partitions(tree: &Tree) -> Result<Vec<Copy>> {
    let mut out = Vec::new();
    for rule in PARTITIONS {
        add_rule(tree, rule.from, rule, rule.to, &mut out)?;
    }
    for (from, to) in FILES {
        if tree.exists(from)? {
            out.push(Copy { from: (*from).into(), to: (*to).into() });
        }
    }
    Ok(out)
}

/// Files of a mounted module.
pub(crate) fn module(tree: &Tree, name: &str) -> Result<Vec<Copy>> {
    let mut out = Vec::new();
    for rule in MODULES {
        // Two modules have an `etc/icu`: the data itself, and its time zones, which are newer than those in the data.
        let to = match (rule.from, name) {
            ("etc/icu", "com.android.tzdata") => "tz/icu",
            ("etc/icu", _) => "icu",
            _ => rule.to,
        };
        add_rule(tree, &format!("/apex/{name}/{}", rule.from), rule, to, &mut out)?;
    }
    Ok(out)
}

/// Names of the native libraries that the folder has: the public ones, and the few that they need.
pub(crate) fn library_names(tree: &Tree, abi: Abi) -> Result<BTreeSet<String>> {
    let text = tree.read("/system/etc/public.libraries.txt")?;
    let other = if abi == Abi::ArmeabiV7a { "64" } else { "32" };
    let mut names: BTreeSet<String> = LIBRARIES.iter().map(|n| (*n).to_owned()).collect();
    for line in String::from_utf8_lossy(&text).lines() {
        let mut words = line.split_whitespace();
        // `libclang_rt` is for builds with a sanitizer. Lines can say `32` or `64` for libraries of one word size.
        if let Some(name) = words.next().filter(|n| n.ends_with(".so") && !n.starts_with("libclang_rt"))
            && words.all(|w| w != other)
        {
            names.insert(name.to_owned());
        }
    }
    Ok(names)
}

/// Libraries that lie in the system partition itself. Links into modules are left to [`module_libraries`].
pub(crate) fn system_libraries(tree: &Tree, names: &BTreeSet<String>, abi: Abi) -> Result<Vec<Copy>> {
    let (folder, linker) = abi.places();
    let mut out = Vec::new();
    let from = format!("/system/bin/{linker}");
    if tree.find_link(&from).is_ok_and(|f| f.kind() == Kind::File) {
        out.push(Copy { from, to: format!("lib/{abi}/{linker}") });
    }
    for name in names {
        let from = format!("/system/{folder}/{name}");
        match tree.find_link(&from) {
            Ok(found) if found.kind() == Kind::File => {
                out.push(Copy { from, to: format!("lib/{abi}/{name}") })
            }
            Ok(_) => {}
            Err(error) if error.is_missing() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(out)
}

/// Libraries of a mounted module, and the dynamic linker.
pub(crate) fn module_libraries(
    tree: &Tree,
    module: &str,
    names: &BTreeSet<String>,
    abi: Abi,
) -> Result<Vec<Copy>> {
    let (folder, linker) = abi.places();
    let to = format!("lib/{abi}");
    let mut out = Vec::new();
    for part in ["/bionic", ""] {
        let dir = format!("/apex/{module}/{folder}{part}");
        let listed = match tree.list(&dir) {
            Ok(listed) => listed,
            Err(error) if error.is_missing() => continue,
            Err(error) => return Err(error),
        };
        for (name, kind) in listed {
            if kind == Kind::File && names.contains(&name) {
                out.push(Copy { from: format!("{dir}/{name}"), to: format!("{to}/{name}") });
            }
        }
    }
    let from = format!("/apex/{module}/bin/{linker}");
    if module == "com.android.runtime" && tree.exists(&from)? {
        out.push(Copy { from, to: format!("{to}/{linker}") });
    }
    Ok(out)
}
