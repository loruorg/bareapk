//! Looks for dependencies that compile C, on every system that the project builds for.

use std::process::Command;

const TARGETS: [&str; 9] = [
    "aarch64-apple-darwin",
    "aarch64-pc-windows-msvc",
    "aarch64-unknown-linux-gnu",
    "loongarch64-unknown-linux-gnu",
    "riscv64gc-unknown-linux-gnu",
    "wasm32-unknown-unknown",
    "x86_64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu",
];
/// Crates that call a compiler of another language.
const COMPILERS: [&str; 3] = ["cc", "cmake", "bindgen"];
/// Crates that name a compiler but use it only with one feature.
const HARMLESS_WITHOUT: [(&str, &str); 1] = [("wayland-backend", "log")];

fn tree(target: &str, edges: &str, of: &str, more: &[&str]) -> Result<String, String> {
    let mut command = Command::new(env!("CARGO"));
    command.args(["tree", "--workspace", "--all-features", "--prefix", "none", "--target", target]);
    let out = command.args(["--edges", edges, "--invert", of]).args(more).output();
    let out = out.map_err(|error| format!("cannot run cargo: {error}"))?;
    let errors = String::from_utf8_lossy(&out.stderr);
    // A crate that is not in the lock file at all.
    if !out.status.success() && !errors.contains("did not match any packages") {
        return Err(errors.into_owned());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The names of the crates that use another one directly.
fn users(tree: &str) -> impl Iterator<Item = &str> {
    // The first line is the crate itself. Kinds of dependencies are in brackets.
    let lines = tree.lines().skip(1).filter(|line| !line.starts_with('['));
    lines.filter_map(|line| line.split_whitespace().next())
}

fn is_harmless(target: &str, user: &str) -> Result<bool, String> {
    let Some((_, feature)) = HARMLESS_WITHOUT.iter().find(|(name, _)| *name == user) else {
        return Ok(false);
    };
    let features = tree(target, "features", user, &[])?;
    Ok(!features.lines().any(|line| line.starts_with(&format!("{user} feature \"{feature}\""))))
}

pub fn run(_: &[String]) -> Result<(), String> {
    for target in TARGETS {
        for compiler in COMPILERS {
            let tree = tree(target, "normal,build", compiler, &["--depth", "1"])?;
            for user in users(&tree) {
                if !is_harmless(target, user)? {
                    return Err(format!("`{user}` compiles C on {target}: it uses the crate `{compiler}`"));
                }
            }
        }
    }
    println!("No dependency compiles C.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_are_the_lines_below_the_first() {
        let tree = "cc v1.16.0\n[build-dependencies]\nwayland-backend v0.3.17\nring v0.17.0 (*)\n";
        assert_eq!(users(tree).collect::<Vec<_>>(), ["wayland-backend", "ring"]);
        assert_eq!(users("").count(), 0);
    }
}
