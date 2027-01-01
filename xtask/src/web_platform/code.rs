//! The classes of the platform as DEX files: those that the demo needs, and all others.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use bareapk_apk::zip::Archive;
use bareapk_dex::Dex;

use super::Result;
use super::sources::LIBCORE;
use crate::java_fixtures::{Tools, execute};

/// Packages of the framework that the core classes know.
const KNOWN: [&str; 15] = [
    "android/annotation/",
    "android/compat/",
    "android/icu/",
    "android/system/",
    "com/android/i18n/",
    "com/android/icu/",
    "com/android/okhttp/",
    "com/android/org/conscrypt/",
    "dalvik/",
    "java/",
    "javax/",
    "jdk/",
    "libcore/",
    "org/",
    "sun/",
];
pub const HELPERS: &str = "helpers.zip";
/// The compiler asks for them. The DEX compiler replaces each use, so no device has them.
const STUBS: [&str; 3] =
    ["module-info", "java/lang/invoke/LambdaMetafactory", "java/lang/invoke/SerializedLambda"];

pub fn files(folder: &Path, end: &str, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut entries =
        std::fs::read_dir(folder)?.map(|e| Ok(e?.path())).collect::<std::io::Result<Vec<_>>>()?;
    entries.sort();
    for path in entries {
        if path.is_dir() {
            files(&path, end, out)?;
        } else if path.to_str().is_some_and(|name| name.ends_with(end)) {
            out.push(path);
        }
    }
    Ok(())
}

fn write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(path, data)
}

/// Compiles the core classes (`java.*`, `sun.*`) out of their sources, beside the classes of the JAR. Gives a JAR of them.
pub fn compile_core(tools: &Tools, jar_file: &Path, sources: &Path, work: &Path) -> Result<PathBuf> {
    let made = work.join("core.jar");
    if made.exists() {
        return Ok(made);
    }
    let jar = Archive::open(jar_file)?;
    println!("compiling the core classes");
    let classes = work.join("classes");
    if classes.exists() {
        std::fs::remove_dir_all(&classes)?;
    }
    let mut before = BTreeSet::new();
    for entry in jar.entries() {
        let name = jar.name(&entry);
        if name.ends_with(".class") && KNOWN.iter().any(|package| name.starts_with(package)) {
            write(&classes.join(&*name), &jar.read_checked(&entry)?)?;
            before.insert(classes.join(&*name));
        }
    }
    let core = sources.join(LIBCORE.name);
    let (main, stubs) = (core.join("ojluni/src/main/java"), core.join("ojluni/src/lambda/java"));
    let mut code = Vec::new();
    files(&main, ".java", &mut code)?;
    code.extend(STUBS[1..].iter().map(|name| stubs.join(format!("{name}.java"))));
    code.push(core.join("luni/src/module/java/module-info.java"));
    let list: String = code.iter().map(|path| format!("{}\n", path.display())).collect();
    let list_file = work.join("sources.txt");
    std::fs::write(&list_file, list)?;
    execute(
        Command::new(tools.java.join("javac"))
            // The sources are the module `java.base` themselves.
            .args(["--system=none", "-source", "17", "-target", "17", "-g:source,lines"])
            .args(["-XDstringConcat=inline", "-proc:none", "-nowarn", "-encoding", "UTF-8", "-d"])
            .arg(&classes)
            .arg(format!("@{}", list_file.display())),
    )?;
    let mut all = Vec::new();
    files(&classes, ".class", &mut all)?;
    for path in all.iter().filter(|path| before.contains(*path)) {
        std::fs::remove_file(path)?;
    }
    for name in STUBS {
        std::fs::remove_file(classes.join(format!("{name}.class")))?;
    }
    let part = work.join("core.part");
    execute(
        Command::new(tools.java.join("jar"))
            .args(["--create", "--no-manifest", "--file"])
            .arg(&part)
            .arg("-C")
            .arg(&classes)
            .arg("."),
    )?;
    std::fs::remove_dir_all(&classes)?;
    std::fs::rename(&part, &made)?;
    Ok(made)
}

/// Runs the DEX compiler. `helpers` names the archive for classes that belong to no single input, such as that for records, and
/// the option for it: one run writes it, and the next ones read it.
pub fn d8(
    tools: &Tools,
    options: &[&str],
    helpers: (&str, &Path),
    inputs: &[PathBuf],
    to: &Path,
) -> Result<()> {
    execute(
        Command::new(tools.java.join("java"))
            .args(["-Xmx4g", "-cp"])
            .arg(&tools.d8)
            .args(["com.android.tools.r8.D8", "--release", "--min-api", "34", "--android-platform-build"])
            .args(options)
            .arg(helpers.0)
            .arg(helpers.1)
            .arg("--output")
            .arg(to)
            .args(inputs),
    )?;
    Ok(())
}

/// A copy that begins where a reader of DEX files wants it.
pub struct Aligned {
    words: Vec<u32>,
    len: usize,
}

impl Aligned {
    pub fn new(data: &[u8]) -> Self {
        let mut words = vec![0; data.len().div_ceil(4)];
        bytemuck::cast_slice_mut(&mut words)[..data.len()].copy_from_slice(data);
        Self { words, len: data.len() }
    }

    pub fn bytes(&self) -> &[u8] {
        &bytemuck::cast_slice(&self.words)[..self.len]
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        &mut bytemuck::cast_slice_mut(&mut self.words)[..self.len]
    }
}

/// All classes of the platform, each in a DEX file of its own.
pub struct Classes {
    archive: Archive,
    /// The files by the name of their class, for example `java/lang/Object`.
    names: BTreeMap<String, String>,
}

impl Classes {
    pub fn make(tools: &Tools, jar_file: &Path, sources: &Path, work: &Path) -> Result<Self> {
        std::fs::create_dir_all(work)?;
        let each = work.join("each.zip");
        if !each.exists() {
            let core = compile_core(tools, jar_file, sources, work)?;
            println!("making DEX files");
            let part = work.join("part.zip");
            // The compiler refuses to write over an old one.
            let helpers = work.join(HELPERS);
            if helpers.exists() {
                std::fs::remove_file(&helpers)?;
            }
            let helpers = ("--globals-output", &*helpers);
            d8(tools, &["--file-per-class-file"], helpers, &[jar_file.to_owned(), core], &part)?;
            std::fs::rename(&part, &each)?;
        }
        let archive = Archive::open(&each)?;
        let name = |entry| {
            let file = archive.name(&entry).into_owned();
            file.strip_suffix(".dex").map(|class| (class.to_owned(), file.clone()))
        };
        let names = archive.entries().filter_map(name).collect();
        Ok(Self { archive, names })
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.keys().map(String::as_str)
    }

    /// Adds the classes that others of the set need when they are linked.
    pub fn close(&self, wanted: impl Iterator<Item = String>) -> Result<BTreeSet<String>> {
        let mut open: Vec<String> = wanted.collect();
        let mut out = BTreeSet::new();
        while let Some(name) = open.pop() {
            let Some(file) = self.names.get(&name).filter(|_| !out.contains(&name)) else { continue };
            let data = Aligned::new(&self.archive.read_name(file)?);
            let dex = Dex::parse(data.bytes())?;
            for class in dex.class_defs() {
                let interfaces = dex.type_list(class.interfaces_off)?;
                for id in class.superclass.into_iter().chain(interfaces.iter()) {
                    let text = dex.type_name(id)?.to_string();
                    open.extend(text.strip_prefix('L').and_then(|t| t.strip_suffix(';')).map(str::to_owned));
                }
            }
            out.insert(name);
        }
        Ok(out)
    }

    /// The names of the classes that are not in a set, each with the bytes of its own DEX file, sorted.
    pub fn others<'a>(&'a self, chosen: &'a BTreeSet<String>) -> impl Iterator<Item = (&'a str, u64)> + 'a {
        let size = |file: &str| self.archive.find(file).map_or(0, |entry| entry.len);
        let others = self.names.iter().filter(|(class, _)| !chosen.contains(*class));
        others.map(move |(class, file)| (class.as_str(), size(file)))
    }

    /// Puts classes into as few DEX files as possible in the folder `to`, and gives their paths. Several threads can do this at
    /// the same time, each for another folder.
    pub fn merge<'a>(
        &self,
        tools: &Tools,
        work: &Path,
        to: &Path,
        classes: impl Iterator<Item = &'a str>,
    ) -> Result<Vec<PathBuf>> {
        let name = to.file_name().and_then(|name| name.to_str()).ok_or("the folder has no name")?;
        let parts = work.join(format!("parts-{name}"));
        for folder in [&parts, &to.to_owned()] {
            if folder.exists() {
                std::fs::remove_dir_all(folder)?;
            }
            std::fs::create_dir_all(folder)?;
        }
        let mut inputs = Vec::new();
        for class in classes {
            let file = self.names.get(class).ok_or_else(|| format!("there is no class {class}"))?;
            let path = parts.join(format!("{}.dex", inputs.len()));
            std::fs::write(&path, self.archive.read_name(file)?)?;
            inputs.push(path);
        }
        // The command line would be too long.
        let list = parts.join("list.txt");
        std::fs::write(&list, inputs.iter().map(|path| format!("{}\n", path.display())).collect::<String>())?;
        let helpers = ("--globals", &*work.join(HELPERS));
        d8(tools, &[], helpers, &[PathBuf::from(format!("@{}", list.display()))], to)?;
        std::fs::remove_dir_all(&parts)?;
        let mut out = Vec::new();
        files(to, ".dex", &mut out)?;
        out.sort_by_key(|path| (path.as_os_str().len(), path.clone()));
        Ok(out)
    }
}
