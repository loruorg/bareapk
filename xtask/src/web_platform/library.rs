//! A library outside of the boot path. Only an app that names it, or that was made before it left the boot path, gets its
//! classes. Other apps can bring classes with the same names.

use std::path::Path;
use std::process::Command;

use super::code::{self, HELPERS};
use super::sources::HTTP;
use super::{Result, folder};
use crate::java_fixtures::{Tools, execute};

/// Its name in a manifest.
pub const NAME: &str = "org.apache.http.legacy";

/// The place of a library in the platform folder.
pub fn file(name: &str) -> String {
    format!("framework/optional/{name}.dex")
}

/// Compiles the library out of its sources into one DEX file.
pub fn make(tools: &Tools, jar_file: &Path, sources: &Path, work: &Path, platform: &Path) -> Result<()> {
    let core = code::compile_core(tools, jar_file, sources, work)?;
    let folder = work.join("library");
    if folder.exists() {
        std::fs::remove_dir_all(&folder)?;
    }
    let (classes, dex) = (folder.join("classes"), folder.join("dex"));
    std::fs::create_dir_all(&classes)?;
    std::fs::create_dir_all(&dex)?;
    let mut code = Vec::new();
    for part in HTTP.folders {
        code::files(&sources.join(HTTP.name).join(part), ".java", &mut code)?;
    }
    let list: String = code.iter().map(|path| format!("{}\n", path.display())).collect();
    let list_file = folder.join("sources.txt");
    std::fs::write(&list_file, list)?;
    let known = std::env::join_paths([core.as_path(), jar_file])?;
    execute(
        Command::new(tools.java.join("javac"))
            .args(["-source", "8", "-target", "8", "-bootclasspath"])
            .arg(known)
            .args(["-g:source,lines", "-proc:none", "-nowarn", "-encoding", "UTF-8", "-d"])
            .arg(&classes)
            .arg(format!("@{}", list_file.display())),
    )?;
    let jar = folder.join("library.jar");
    execute(
        Command::new(tools.java.join("jar"))
            .args(["--create", "--no-manifest", "--file"])
            .arg(&jar)
            .arg("-C")
            .arg(&classes)
            .arg("."),
    )?;
    code::d8(tools, &[], ("--globals", &work.join(HELPERS)), &[jar], &dex)?;
    folder::write(&platform.join(file(NAME)), &std::fs::read(dex.join("classes.dex"))?)?;
    std::fs::remove_dir_all(folder)?;
    Ok(())
}
