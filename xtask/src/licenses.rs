//! Writes the licenses of all crates that are in the program, for the packages of a release.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// Beginnings of the names of files with a license.
const FILES: [&str; 5] = ["LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "NOTICE"];

/// The parts of the program that this command names.
#[derive(Debug, PartialEq)]
struct Package {
    name: String,
    version: String,
    license: String,
    repository: String,
    manifest: String,
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_owned()
}

/// Every package that the program has code of, for one target or for all, without those of this repository.
fn packages(metadata: &Value, root: &str) -> Result<Vec<Package>, String> {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let all: BTreeMap<String, Value> =
        list(&metadata["packages"]).into_iter().map(|package| (text(&package, "id"), package)).collect();
    let nodes: BTreeMap<String, Value> =
        list(&metadata["resolve"]["nodes"]).into_iter().map(|node| (text(&node, "id"), node)).collect();
    let first = all.iter().find(|(_, package)| package["name"] == root).map(|(id, _)| id.clone());
    let mut open = vec![first.ok_or_else(|| format!("there is no crate `{root}`"))?];
    let mut seen = BTreeSet::new();
    while let Some(id) = open.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for dependency in list(&nodes.get(&id).unwrap_or(&Value::Null)["deps"]) {
            // Crates that only the build or the tests need are not in the program.
            if list(&dependency["dep_kinds"]).iter().any(|kind| kind["kind"].is_null()) {
                open.push(text(&dependency, "pkg"));
            }
        }
    }
    let foreign = |id: &String| all.get(id).filter(|package| !package["source"].is_null());
    let mut out: Vec<Package> = seen
        .iter()
        .filter_map(foreign)
        .map(|package| Package {
            name: text(package, "name"),
            version: text(package, "version"),
            license: text(package, "license"),
            repository: text(package, "repository"),
            manifest: text(package, "manifest_path"),
        })
        .collect();
    out.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    Ok(out)
}

/// The texts of the license files in the folder of a crate.
fn texts(folder: &Path) -> Result<Vec<String>, String> {
    let fail = |error: std::io::Error| format!("cannot read {}: {error}", folder.display());
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder).map_err(fail)? {
        let path = entry.map_err(fail)?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_uppercase();
        if path.is_file() && FILES.iter().any(|start| name.starts_with(start)) {
            files.push(path);
        }
    }
    files.sort();
    let read = |path: &std::path::PathBuf| {
        let bytes =
            std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        Ok(String::from_utf8_lossy(&bytes).replace("\r\n", "\n").trim().to_owned())
    };
    files.iter().map(read).collect()
}

/// A list of all crates, then each text once with the crates that have it.
fn document(packages: &[(Package, Vec<String>)]) -> String {
    let mut out = String::from(
        "The BareAPK program has code of the crates below. Their source is at https://crates.io/crates/NAME/VERSION.\n\n",
    );
    let mut owners: Vec<(&str, Vec<String>)> = Vec::new();
    for (package, texts) in packages {
        let name = format!("{} {}", package.name, package.version);
        let place = Some(&package.repository).filter(|place| !place.is_empty());
        out += &format!("{name}: {}", package.license);
        place.into_iter().for_each(|place| out += &format!(", {place}"));
        out.push('\n');
        for text in texts {
            match owners.iter_mut().find(|(known, _)| known == text) {
                Some((_, names)) => names.push(name.clone()),
                None => owners.push((text, vec![name.clone()])),
            }
        }
    }
    for (text, names) in owners {
        out += &format!("\n{}\n{}\n\n{text}\n", "=".repeat(80), names.join(", "));
    }
    out
}

/// `cargo xtask licenses FILE [TARGET]`.
pub fn run(arguments: &[String]) -> Result<(), String> {
    let Some(file) = arguments.first() else { return Err("give the file to write".to_owned()) };
    let mut command = Command::new(env!("CARGO"));
    command.args(["metadata", "--format-version", "1", "--locked"]);
    if let Some(target) = arguments.get(1) {
        command.args(["--filter-platform", target]);
    }
    let out = command.output().map_err(|error| format!("cannot run cargo: {error}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    let metadata: Value = serde_json::from_slice(&out.stdout).map_err(|error| format!("cargo: {error}"))?;
    let mut all = Vec::new();
    for package in packages(&metadata, "bareapk")? {
        let folder = Path::new(&package.manifest).parent().ok_or("a crate has no folder")?;
        let texts = texts(folder)?;
        all.push((package, texts));
    }
    std::fs::write(file, document(&all)).map_err(|error| format!("cannot write {file}: {error}"))?;
    println!("{file} has the licenses of {} crates.", all.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn follows_only_what_is_in_the_program() {
        let package = |name: &str, source: Value| {
            json!({ "id": name, "name": name, "version": "1.0.0", "license": "MIT", "source": source,
                "manifest_path": format!("/{name}/Cargo.toml") })
        };
        let uses = |name: &str, kind: Value| json!({ "pkg": name, "dep_kinds": [{ "kind": kind }] });
        let metadata = json!({
            "packages": [package("bareapk", Value::Null), package("a", json!("registry")), package("b", json!("registry")),
                package("own", Value::Null), package("tests", json!("registry"))],
            "resolve": { "nodes": [
                { "id": "bareapk", "deps": [uses("own", Value::Null), uses("tests", json!("dev"))] },
                { "id": "own", "deps": [uses("a", Value::Null)] },
                { "id": "a", "deps": [uses("b", json!("build")), uses("a", Value::Null)] },
            ] },
        });
        let names: Vec<_> = packages(&metadata, "bareapk").unwrap().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["a"]);
        assert!(packages(&metadata, "other").is_err());
    }

    #[test]
    fn has_each_text_once() {
        let package = |name: &str| Package {
            name: name.into(),
            version: "1.0.0".into(),
            license: "MIT".into(),
            repository: String::new(),
            manifest: String::new(),
        };
        let all = [(package("a"), vec!["Text".to_owned()]), (package("b"), vec!["Text".to_owned()])];
        let out = document(&all);
        assert_eq!(out.matches("Text").count(), 1);
        assert!(out.contains("\na 1.0.0: MIT\n") && out.contains("\na 1.0.0, b 1.0.0\n"), "{out}");
    }
}
