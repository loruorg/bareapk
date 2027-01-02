//! Names that an app must not find on a phone: that of this program, and those of the computer.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use serde_json::Value;

use super::Facts;
use super::profile::{SHOWN, WAY};

/// Words of graphics cards and processors of computers. A phone has none of them.
const OF_COMPUTERS: [&str; 16] = [
    "NVIDIA",
    "GeForce",
    "Radeon",
    "AMD",
    "AuthenticAMD",
    "GenuineIntel",
    "Intel(R)",
    "Mesa",
    "llvmpipe",
    "SwiftShader",
    "ANGLE",
    "Direct3D",
    "wgpu",
    "QEMU",
    "VirtualBox",
    "Apple M",
];

/// A word that is left, and the line with it.
#[derive(Debug, PartialEq)]
pub struct Left {
    pub word: String,
    pub place: String,
    pub line: String,
}

/// What names this computer and its user.
pub fn names_of_computer() -> Vec<String> {
    let read = |path: &str| std::fs::read_to_string(path).map(|text| text.trim().to_owned()).ok();
    let model = read("/proc/cpuinfo").and_then(|all| {
        let line = all.lines().find(|line| line.starts_with("model name"))?;
        Some(line.split_once(':')?.1.trim().to_owned())
    });
    let host = read("/proc/sys/kernel/hostname").or_else(|| std::env::var("COMPUTERNAME").ok());
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).ok();
    // How much memory and how large a disk somebody has says a lot, too. Both are in kilobytes here.
    let memory = read("/proc/meminfo").unwrap_or_default();
    let of_memory = ["MemTotal:", "SwapTotal:"].iter().filter_map(|name| {
        let line = memory.lines().find(|line| line.starts_with(name))?;
        line.split_whitespace().nth(1).map(str::to_owned)
    });
    // A word such as `linux` names no computer.
    let is_name = |name: &String| name.len() > 3 && !["localhost", "linux"].contains(&name.as_str());
    let names = [model, host, home, read("/proc/sys/kernel/osrelease"), disk()].into_iter().flatten();
    names.chain(of_memory).filter(is_name).collect()
}

/// The kilobytes of the disk of this computer.
fn disk() -> Option<String> {
    let shown = Command::new("df").args(["-k", "/"]).output().ok()?;
    let text = String::from_utf8_lossy(&shown.stdout).into_owned();
    text.lines().nth(1)?.split_whitespace().nth(1).map(str::to_owned)
}

/// If a word stands alone in a line: no letter or digit is around it.
fn has_word(line: &str, word: &str) -> bool {
    line.match_indices(word).any(|(at, _)| {
        let before = line[..at].chars().next_back();
        let after = line[at + word.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// The texts of a phone that have a word of a computer themselves, the longest first. Some makers use ANGLE.
fn of_phone<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) if OF_COMPUTERS.iter().any(|word| has_word(text, word)) => out.push(text),
        Value::Array(all) => all.iter().for_each(|one| of_phone(one, out)),
        Value::Object(all) => all.values().for_each(|one| of_phone(one, out)),
        _ => {}
    }
    out.sort_by_key(|text| std::cmp::Reverse(text.len()));
}

/// Each place with one of the words. The same line of a place counts once. What the phone says itself does not count.
pub fn search(
    facts: &Facts,
    texts: &BTreeMap<String, String>,
    of_computer: &[String],
    phone: Option<&Value>,
) -> Vec<Left> {
    let mut given = Vec::new();
    if let Some(phone) = phone {
        of_phone(phone, &mut given);
    }
    let answers = facts.0.values().flatten().filter(|one| ![WAY, SHOWN].contains(&one.way.as_str()));
    let answers = answers.map(|one| (format!("{}, {}", one.fact, one.way), one.answer.as_str()));
    let texts = texts.iter().map(|(place, text)| (place.clone(), text.as_str()));
    let (mut out, mut seen) = (Vec::new(), BTreeSet::new());
    for (place, text) in answers.chain(texts) {
        if place.to_lowercase().contains("bareapk") && seen.insert((String::new(), place.clone())) {
            out.push(Left {
                word: "BareAPK".into(),
                place: place.clone(),
                line: "the name of the place".into(),
            });
        }
        for line in text.lines() {
            let own = line.to_lowercase().contains("bareapk").then(|| "BareAPK".to_owned());
            let rest = given.iter().fold(line.to_owned(), |line, own| line.replace(own, ""));
            let computers =
                OF_COMPUTERS.iter().filter(|word| has_word(&rest, word)).map(|word| (*word).to_owned());
            let names = of_computer.iter().filter(|name| line.contains(name.as_str())).cloned();
            for word in own.into_iter().chain(computers).chain(names) {
                if seen.insert((format!("{word} {place}"), line.to_owned())) {
                    out.push(Left { word, place: place.clone(), line: line.trim().to_owned() });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::facts::Answer;

    #[test]
    fn finds_names_once_for_each_line() {
        let mut facts = Facts::default();
        facts.add([Answer::new("host", "Build", "bareapk"), Answer::new("gpu", "Java", "AMDGPU of a rose")]);
        let texts = BTreeMap::from([
            ("getprop".to_owned(), "[a]: [BareAPK]\n[a]: [BareAPK]\n[b]: [Mali]".to_owned()),
            ("/proc/version".to_owned(), "Linux 6.1-garden (AMD)".to_owned()),
        ]);
        let left = search(&facts, &texts, &["6.1-garden".to_owned()], None);
        let found: Vec<(&str, &str)> = left.iter().map(|l| (l.word.as_str(), l.place.as_str())).collect();
        let wanted = [
            ("BareAPK", "host, Build"),
            ("AMD", "/proc/version"),
            ("6.1-garden", "/proc/version"),
            ("BareAPK", "getprop"),
        ];
        assert_eq!(found, wanted);
    }

    #[test]
    fn a_phone_can_have_a_word_of_computers() {
        let phone = json!({ "graphics": { "renderer": "ANGLE (Rose 9)", "extensions": ["GL_ANGLE_rose", "GL_ANGLE_rose_2"] } });
        let mut facts = Facts::default();
        facts.add([
            Answer::new("renderer", "Java", "ANGLE (Rose 9)"),
            Answer::new("renderer", "webgl", "ANGLE (Radeon 9)"),
            Answer::new("extensions", "C", "GL_ANGLE_rose GL_ANGLE_rose_2"),
        ]);
        let found = search(&facts, &BTreeMap::new(), &[], Some(&phone));
        let found: Vec<(&str, &str)> = found.iter().map(|l| (l.word.as_str(), l.place.as_str())).collect();
        assert_eq!(found, [("Radeon", "renderer, webgl"), ("ANGLE", "renderer, webgl")]);
    }
}
