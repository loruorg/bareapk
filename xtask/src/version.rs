//! One version for the crates and all language packages.

use std::path::Path;

/// File, the text before the version, and the text after it.
const PLACES: &[(&str, &str, &str)] = &[
    ("bindings/python/pyproject.toml", "\nversion = \"", "\""),
    ("bindings/javascript/package.json", "\n  \"version\": \"", "\""),
    ("bindings/java/pom.xml", "<artifactId>bareapk</artifactId>\n  <version>", "<"),
    ("bindings/csharp/src/BareApk.csproj", "<Version>", "<"),
    ("bindings/ruby/bareapk.gemspec", "spec.version = \"", "\""),
    ("README.md", "This is version ", ". Its commands"),
];

/// `cargo xtask version 1.2.3` sets the version everywhere. `--check` fails when a place has another one than `Cargo.toml`.
pub fn run(arguments: &[String]) -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask is not in the repository")?;
    let manifest = read(&root.join("Cargo.toml"))?;
    let old = part(&manifest, "[workspace.package]\nversion = \"", "\"")
        .ok_or("Cargo.toml has no version")?
        .to_owned();
    let new = match arguments.first().map(String::as_str) {
        Some("--check") => return check(root, &old),
        Some(version) if version.split('.').count() == 3 => version,
        _ => return Err("give a version such as 1.2.3, or --check".to_owned()),
    };
    // The workspace crates name each other with exactly this version.
    let manifest = manifest
        .replacen(&format!("version = \"{old}\""), &format!("version = \"{new}\""), 1)
        .lines()
        .map(|line| {
            let own = line.starts_with("bareapk");
            if own { line.replace(&format!("\"={old}\""), &format!("\"={new}\"")) } else { line.to_owned() }
        })
        .fold(String::new(), |all, line| all + &line + "\n");
    write(&root.join("Cargo.toml"), &manifest)?;
    for (file, before, after) in PLACES {
        let path = root.join(file);
        let text = read(&path)?;
        let current = part(&text, before, after).ok_or_else(|| format!("{file} has no version"))?.to_owned();
        let text = text.replacen(&format!("{before}{current}{after}"), &format!("{before}{new}{after}"), 1);
        write(&path, &text)?;
    }
    println!(
        "{old} is now {new}. Run `cargo check` and `npm install` in bindings/javascript to update the lock files."
    );
    Ok(())
}

fn check(root: &Path, version: &str) -> Result<(), String> {
    let mut wrong = Vec::new();
    let manifest = read(&root.join("Cargo.toml"))?;
    let exact = format!("version = \"={version}\"");
    if manifest
        .lines()
        .any(|line| line.starts_with("bareapk") && line.contains("version = ") && !line.contains(&exact))
    {
        wrong.push("Cargo.toml");
    }
    for (file, before, after) in PLACES {
        let text = read(&root.join(file))?;
        if part(&text, before, after) != Some(version) {
            wrong.push(*file);
        }
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(format!("these files do not have version {version}: {}", wrong.join(", ")))
    }
}

fn part<'a>(text: &'a str, before: &str, after: &str) -> Option<&'a str> {
    text.split_once(before)?.1.split_once(after).map(|(part, _)| part)
}

fn read(path: &Path) -> Result<String, String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    Ok(text.replace("\r\n", "\n"))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|error| format!("cannot write {}: {error}", path.display()))
}
