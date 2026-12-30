//! Small apps for tests. Each folder of `tests/fixtures/apps` has a manifest, resources in `res` and Java code in `src`.
//! The result is a signed `Name.apk` in `target/fixtures/apps`.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::java_fixtures::{Result, Tools, class_files, execute};

const PASSWORD: &str = "password";

/// Builds all apps, or those with the given names.
pub fn run(names: &[String]) -> std::result::Result<(), String> {
    build(names).map_err(|e| e.to_string())
}

fn build(names: &[String]) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let out = target.join("fixtures/apps");
    std::fs::create_dir_all(&out)?;
    let tools = Tools::find()?;
    let key = out.join("key.p12");
    if !key.exists() {
        // The key signs nothing but these apps, so its password is no secret.
        execute(
            Command::new(tools.java.join("keytool"))
                .args(["-genkeypair", "-storetype", "PKCS12", "-alias", "key", "-keyalg", "RSA"])
                .args([
                    "-validity",
                    "10000",
                    "-dname",
                    "CN=BareAPK tests",
                    "-storepass",
                    PASSWORD,
                    "-keystore",
                ])
                .arg(&key),
        )?;
    }
    let mut count = 0;
    for entry in std::fs::read_dir(root.join("tests/fixtures/apps"))? {
        let source = entry?.path();
        let name = source.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_owned();
        if source.join("AndroidManifest.xml").is_file() && (names.is_empty() || names.contains(&name)) {
            build_app(&tools, &source, &out.join(&name), &key, &out.join(format!("{name}.apk")))?;
            count += 1;
        }
    }
    println!("{count} apps in {}", out.display());
    Ok(())
}

fn java_files(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            java_files(&path, found)?;
        } else if path.extension().is_some_and(|e| e == "java") {
            found.push(path);
        }
    }
    Ok(())
}

fn build_app(tools: &Tools, source: &Path, work: &Path, key: &Path, apk: &Path) -> Result<()> {
    if work.exists() {
        std::fs::remove_dir_all(work)?;
    }
    let folder = |name: &str| -> Result<PathBuf> {
        let path = work.join(name);
        std::fs::create_dir_all(&path)?;
        Ok(path)
    };
    let (generated, classes, dex) = (folder("generated")?, folder("classes")?, folder("dex")?);
    let (resources, package) = (work.join("resources.zip"), work.join("package.apk"));
    let aapt2 = tools.android.join("aapt2");
    execute(
        Command::new(&aapt2).args(["compile", "--dir"]).arg(source.join("res")).arg("-o").arg(&resources),
    )?;
    execute(
        Command::new(&aapt2)
            .args(["link", "-I"])
            .arg(&tools.platform)
            .arg("--manifest")
            .arg(source.join("AndroidManifest.xml"))
            .arg("--java")
            .arg(&generated)
            .arg("-o")
            .arg(&package)
            .arg(&resources),
    )?;
    let mut code = Vec::new();
    java_files(&source.join("src"), &mut code)?;
    java_files(&generated, &mut code)?;
    execute(
        Command::new(tools.java.join("javac"))
            .args(["-nowarn", "-g", "--release", "17", "-encoding", "UTF-8", "-cp"])
            .arg(&tools.platform)
            .arg("-d")
            .arg(&classes)
            .args(&code),
    )?;
    let mut made = Vec::new();
    class_files(&classes, &mut made)?;
    execute(
        Command::new(tools.java.join("java"))
            .arg("-cp")
            .arg(&tools.d8)
            .args(["com.android.tools.r8.D8", "--debug", "--min-api", "26", "--lib"])
            .arg(&tools.platform)
            .arg("--output")
            .arg(&dex)
            .args(&made),
    )?;
    // Without compression and a manifest of its own, as packages have it.
    let add = ["--update", "--no-manifest", "--no-compress", "--file"];
    execute(Command::new(tools.java.join("jar")).args(add).arg(&package).arg("-C").arg(&dex).arg("."))?;
    execute(Command::new(tools.android.join("zipalign")).args(["-f", "4"]).arg(&package).arg(apk))?;
    execute(
        Command::new(tools.java.join("java"))
            .arg("-jar")
            .arg(tools.android.join("lib/apksigner.jar"))
            .args(["sign", "--v4-signing-enabled", "false", "--ks-pass"])
            .arg(format!("pass:{PASSWORD}"))
            .arg("--ks")
            .arg(key)
            .arg(apk),
    )?;
    Ok(())
}
