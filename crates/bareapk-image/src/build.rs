//! From packages to the folder.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use bareapk_apk::zip::Archive;
use bytes::Bytes;
use quick_xml::events::Event as Xml;

use crate::fs::Kind;
use crate::layout::{self, Copy};
use crate::package::{Abi, OpenPackage, PackageFile};
use crate::progress::report;
use crate::resources::Resources;
use crate::tree::{Found, Tree};
use crate::write::{BootDex, Info, Library, Source, Writer, read_json};
use crate::{Error, Event, Progress, Result, apex, classpath};

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Replace a folder that exists. Without it, that is an error.
    pub replace: bool,
}

/// Makes the folder `target` from one package, or from packages of the same platform for several processors. The first
/// one gives everything but native libraries.
pub fn build(packages: &[PackageFile], target: &Path, options: &Options, progress: Progress) -> Result<Info> {
    let Some((first, others)) = packages.split_first() else {
        return Err(Error::missing("package"));
    };
    let mut writer = Writer::new(target)?;
    let (mut info, api) = {
        let package = first.open()?;
        let mut job = Job::new(&package, package.abi, &mut writer, true)?;
        job.run(progress)?;
        let (api, properties) = (job.api, job.properties);
        let property = |name: &str| properties.get(name).cloned().unwrap_or_default();
        if let Some(notice) = package.notice()? {
            writer.write("licenses/NOTICE.txt", &notice)?;
        }
        let info = Info {
            version: crate::FORMAT,
            rules: crate::RULES,
            api,
            release: property("ro.build.version.release"),
            security_patch: property("ro.build.version.security_patch"),
            abis: vec![package.abi],
            packages: vec![source(&package, package.abi, first)],
            parts: BTreeSet::new(),
        };
        (info, api)
    };
    for file in others {
        let package = file.open()?;
        add_libraries(&package, package.abi, &mut writer, api, progress)?;
        info.abis.push(package.abi);
        info.packages.push(source(&package, package.abi, file));
    }
    let (files, bytes) = writer.finish(&mut info, options.replace)?;
    report(progress, Event::Finished { files, bytes })?;
    Ok(info)
}

/// Adds the native libraries of another processor type to a folder. [`Abi::package_platform`] tells which
/// package has them.
pub fn add_abi(package: &PackageFile, abi: Abi, folder: &Path, progress: Progress) -> Result<Info> {
    let mut info = Info::read(folder)?;
    if info.rules < crate::RULES {
        let detail = format!("{} is from an older program. Make it again first", folder.display());
        return Err(Error::unsupported("image folder", detail));
    }
    let open = package.open()?;
    let mut writer = Writer::new(folder)?;
    add_libraries(&open, abi, &mut writer, info.api, progress)?;
    if !info.abis.contains(&abi) {
        info.abis.push(abi);
    }
    info.packages.retain(|p| p.abi != abi);
    info.packages.push(source(&open, abi, package));
    let stamps = read_json(&folder.join("files.json"))?;
    writer.merge(&format!("lib/{abi}"), &mut info, stamps)?;
    Ok(info)
}

fn source(package: &OpenPackage, abi: Abi, file: &PackageFile) -> Source {
    Source { id: package.id(), revision: package.revision.clone(), abi, sha1: file.sha1.clone() }
}

fn add_libraries(
    package: &OpenPackage,
    abi: Abi,
    writer: &mut Writer,
    api: u32,
    progress: Progress,
) -> Result<()> {
    if abi != package.abi {
        return Err(Error::unsupported("package", format!("{} has no libraries for {abi}", package.id())));
    }
    let mut job = Job::new(package, abi, writer, false)?;
    // The C library of an older platform works for older processor types, which newer platforms do not have.
    if job.api != api && abi != Abi::ArmeabiV7a {
        return Err(Error::unsupported(
            "package",
            format!("{} has API level {}. The folder has {api}", package.id(), job.api),
        ));
    }
    job.run(progress)
}

struct Job<'a> {
    /// Whose libraries are written.
    abi: Abi,
    writer: &'a mut Writer,
    tree: Tree,
    api: u32,
    properties: HashMap<String, String>,
    /// Without it, only native libraries are written.
    all: bool,
    libraries: BTreeSet<String>,
    /// JAR files of the boot class path, by the path of the list that names them.
    boot: BTreeMap<(u8, String), Vec<String>>,
    /// JAR files of libraries for `uses-library`.
    shared: Vec<Library>,
    /// The DEX files that were written for a JAR.
    dex: HashMap<String, Vec<String>>,
    resources: Resources,
}

impl<'a> Job<'a> {
    fn new(package: &OpenPackage, abi: Abi, writer: &'a mut Writer, all: bool) -> Result<Self> {
        let tree = package.tree()?;
        let text = tree.read("/system/build.prop")?;
        let properties: HashMap<String, String> = String::from_utf8_lossy(&text)
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_once('='))
            .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
            .collect();
        let api = properties.get("ro.build.version.sdk").and_then(|v| v.parse().ok());
        let api = api.ok_or_else(|| Error::malformed("build.prop", "it has no ro.build.version.sdk"))?;
        let libraries = layout::library_names(&tree, abi)?;
        Ok(Self {
            abi,
            writer,
            tree,
            api,
            properties,
            all,
            libraries,
            boot: BTreeMap::new(),
            shared: Vec::new(),
            dex: HashMap::new(),
            resources: Resources::default(),
        })
    }

    fn lib_dir(&self) -> String {
        format!("lib/{}", self.abi)
    }

    fn run(&mut self, progress: Progress) -> Result<()> {
        let modules = self.modules()?;
        let total = modules.len() + 1;
        report(progress, Event::Read { name: "system", done: 0, total })?;
        let mut copies = layout::system_libraries(&self.tree, &self.libraries, self.abi)?;
        if self.all {
            self.read_class_path()?;
            self.read_shared_libraries()?;
            copies.extend(layout::partitions(&self.tree)?);
        }
        self.copy(copies)?;
        self.write_jars("/")?;
        for (n, path) in modules.iter().enumerate() {
            let file = path.rsplit('/').next().unwrap_or(path);
            report(progress, Event::Read { name: file, done: n + 1, total })?;
            self.module(path)?;
        }
        self.check()?;
        if self.all {
            self.write_lists()?;
        }
        Ok(())
    }

    /// The module files. Old packages have some of them as folders.
    fn modules(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for dir in ["/system/apex", "/system_ext/apex", "/product/apex"] {
            let names = match self.tree.list(dir) {
                Ok(names) => names,
                Err(error) if error.is_missing() => continue,
                Err(error) => return Err(error),
            };
            // The libraries of older vendor partitions and an empty test module have nothing for apps.
            let useless = |name: &str| name.starts_with("com.android.vndk.") || name.contains(".cts.shim");
            out.extend(names.into_iter().filter(|(n, _)| !useless(n)).map(|(n, _)| format!("{dir}/{n}")));
        }
        Ok(out)
    }

    fn module(&mut self, path: &str) -> Result<()> {
        let found = self.tree.find(path)?;
        if found.kind() == Kind::Dir {
            return Err(Error::unsupported("package", format!("{path} is a folder, not an APEX file")));
        }
        let module = apex::open(self.tree.read_found(&found)?)?;
        let mount = format!("/apex/{}", module.name);
        self.tree.mount(&mount, module.files);
        let mut copies = layout::module_libraries(&self.tree, &module.name, &self.libraries, self.abi)?;
        if self.all {
            copies.extend(layout::module(&self.tree, &module.name)?);
            let list = format!("{mount}/etc/classpaths/bootclasspath.pb");
            if self.tree.exists(&list)? {
                let jars = classpath::read_fragment(&self.tree.read(&list)?, self.api)?;
                self.add_boot(list, jars);
            }
        }
        self.copy(copies)?;
        self.write_jars(&format!("{mount}/"))?;
        self.tree.unmount(&mount);
        Ok(())
    }

    /// The platform loads the runtime's own module first, then the system partition, then the modules by their paths.
    fn add_boot(&mut self, list: String, jars: Vec<String>) {
        let rank = match list.split('/').nth(2) {
            Some("com.android.art") => 0,
            _ if list.starts_with("/apex/") => 2,
            _ => 1,
        };
        self.boot.insert((rank, list), jars);
    }

    fn boot_jars(&self) -> Vec<&String> {
        let mut seen = BTreeSet::new();
        self.boot.values().flatten().filter(|jar| seen.insert(*jar)).collect()
    }

    fn read_class_path(&mut self) -> Result<()> {
        let list = "/system/etc/classpaths/bootclasspath.pb";
        if self.tree.exists(list)? {
            let jars = classpath::read_fragment(&self.tree.read(list)?, self.api)?;
            self.add_boot(list.to_owned(), jars);
            return Ok(());
        }
        let text = self.tree.read("/init.environ.rc")?;
        let jars = classpath::read_environment(&String::from_utf8_lossy(&text));
        let jars = jars.ok_or_else(|| Error::malformed("init.environ.rc", "it has no BOOTCLASSPATH"))?;
        self.add_boot("/init.environ.rc".to_owned(), jars);
        Ok(())
    }

    fn read_shared_libraries(&mut self) -> Result<()> {
        for partition in ["system", "system_ext", "product"] {
            let dir = format!("/{partition}/etc/permissions");
            let names = match self.tree.list(&dir) {
                Ok(names) => names,
                Err(error) if error.is_missing() => continue,
                Err(error) => return Err(error),
            };
            for (name, _) in names.iter().filter(|(name, _)| name.ends_with(".xml")) {
                let text = self.tree.read(&format!("{dir}/{name}"))?;
                self.shared.extend(shared_libraries(&text)?);
            }
        }
        Ok(())
    }

    /// Writes the DEX files of all JARs below a path.
    fn write_jars(&mut self, below: &str) -> Result<()> {
        let boot = self.boot_jars().into_iter().map(|jar| (jar.clone(), "framework".to_owned()));
        let shared = self.shared.iter().map(|l| (l.jar.clone(), "framework/optional".to_owned()));
        let wanted: Vec<_> = boot
            .chain(shared)
            .filter(|(jar, _)| {
                let module = jar.starts_with("/apex/");
                if below == "/" { !module } else { jar.starts_with(below) }
            })
            .collect();
        for (jar, dir) in wanted {
            // Two permission files can name one library.
            if self.dex.contains_key(&jar) {
                continue;
            }
            // Some libraries are named in the lists, but only products of other makers have them.
            let data = match self.tree.read(&jar) {
                Ok(data) => data,
                Err(error) if error.is_missing() => continue,
                Err(error) => return Err(error),
            };
            let base = jar.rsplit('/').next().unwrap_or(&jar).trim_end_matches(".jar").to_owned();
            let mut files = Vec::new();
            for (n, dex) in dex_files(&data)?.into_iter().enumerate() {
                let number = if n == 0 { String::new() } else { (n + 1).to_string() };
                let file = format!("{dir}/{base}{number}.dex");
                if self.writer.has(&file) {
                    return Err(Error::malformed("package", format!("two JAR files are called {base}")));
                }
                self.writer.write(&file, &dex)?;
                files.push(file);
            }
            if dir == "framework" {
                self.resources.add(&Archive::new(data)?)?;
            }
            self.dex.insert(jar, files);
        }
        Ok(())
    }

    /// Copies files in the order in which they lie on the disk. Links to one file become one file with several names.
    fn copy(&mut self, copies: Vec<Copy>) -> Result<()> {
        let mut found: Vec<(u64, Found, Copy)> = Vec::with_capacity(copies.len());
        for copy in copies {
            match self.tree.find(&copy.from) {
                Ok(file) if file.kind() == Kind::File => {
                    found.push((self.tree.position(&file)?, file, copy));
                }
                Ok(_) => {}
                // A link into a module that is not mounted.
                Err(error) if error.is_missing() => {}
                Err(error) => return Err(error),
            }
        }
        found.sort_by(|a, b| (a.0, &a.1.path).cmp(&(b.0, &b.1.path)));
        let mut last: Option<(String, String)> = None;
        for (_, file, copy) in found {
            let mut to = copy.to;
            let from_module = copy.from.starts_with("/apex/");
            if self.writer.has(&to) && !from_module {
                // Two partitions can have a file of the same name. Both count.
                let partition = copy.from.split('/').nth(1).unwrap_or_default();
                let (dir, name) = to.rsplit_once('/').unwrap_or(("", &to));
                to = format!("{dir}/{partition}.{name}");
            }
            match &last {
                Some((path, written)) if *path == file.path => self.writer.alias(&to, written)?,
                _ => self.writer.write(&to, &self.tree.read_found(&file)?)?,
            }
            last = Some((file.path, to));
        }
        Ok(())
    }

    /// Stops when something is missing without which nothing runs.
    fn check(&self) -> Result<()> {
        let lib = self.lib_dir();
        let mut needed: Vec<String> = ["libc.so", "libm.so", "libdl.so", self.abi.places().1]
            .iter()
            .map(|n| format!("{lib}/{n}"))
            .collect();
        if self.all {
            let files = ["framework-res.apk", "etc/fonts.xml", "tz/tz/tzdata"];
            needed.extend(files.iter().map(|n| (*n).to_owned()));
            for jar in self.boot_jars() {
                if !self.dex.contains_key(jar) {
                    return Err(Error::missing(jar));
                }
            }
            if !self.writer.stamps.keys().any(|n| n.starts_with("icu/icudt")) {
                return Err(Error::missing("etc/icu/icudt*.dat"));
            }
        }
        match needed.into_iter().find(|name| !self.writer.has(name)) {
            Some(name) => Err(Error::missing(name)),
            None => Ok(()),
        }
    }

    fn write_lists(&mut self) -> Result<()> {
        let mut boot = Vec::new();
        for jar in self.boot_jars() {
            let files = self.dex.get(jar).into_iter().flatten();
            boot.extend(files.map(|file| BootDex { file: file.clone(), jar: jar.clone() }));
        }
        let mut shared = BTreeMap::new();
        for mut library in std::mem::take(&mut self.shared) {
            if boot.iter().any(|dex| dex.jar == library.jar) {
                library.files = Vec::new();
            } else if let Some(files) = self.dex.get(&library.jar) {
                library.files.clone_from(files);
            } else {
                continue;
            }
            shared.insert(library.name.clone(), library);
        }
        if let Some(data) = std::mem::take(&mut self.resources).finish() {
            self.writer.write("framework/resources.jar", &data)?;
        }
        self.writer.write_json("framework/boot.json", &boot)?;
        self.writer.write_json("framework/libraries.json", &shared.into_values().collect::<Vec<_>>())
    }
}

/// `classes.dex`, `classes2.dex` and so on, up to the first number that is missing, as the platform reads them.
fn dex_files(jar: &Bytes) -> Result<Vec<Bytes>> {
    let zip = Archive::new(jar.clone())?;
    let mut out = Vec::new();
    loop {
        let number = if out.is_empty() { String::new() } else { (out.len() + 1).to_string() };
        match zip.find(&format!("classes{number}.dex")) {
            Some(entry) => out.push(zip.read_checked(&entry)?),
            None => return Ok(out),
        }
    }
}

/// The `<library>` elements of a permission file.
fn shared_libraries(xml: &[u8]) -> Result<Vec<Library>> {
    let bad = |e: &dyn std::fmt::Display| Error::malformed("permission file", e.to_string());
    let mut reader = quick_xml::Reader::from_str(std::str::from_utf8(xml).map_err(|e| bad(&e))?);
    let mut out = Vec::new();
    loop {
        match reader.read_event().map_err(|e| bad(&e))? {
            Xml::Eof => return Ok(out),
            Xml::Start(tag) | Xml::Empty(tag) => {
                if !matches!(tag.name().as_ref(), "library" | "apex-library" | "updatable-library") {
                    continue;
                }
                let attribute = |name: &str| -> Result<String> {
                    let value = tag.try_get_attribute(name).map_err(|e| bad(&e))?;
                    Ok(value.map(|v| v.value.into_owned()).unwrap_or_default())
                };
                let dependencies = attribute("dependency")?;
                out.push(Library {
                    name: attribute("name")?,
                    jar: attribute("file")?,
                    files: Vec::new(),
                    dependencies: dependencies
                        .split(':')
                        .filter(|d| !d.is_empty())
                        .map(str::to_owned)
                        .collect(),
                });
            }
            _ => {}
        }
    }
}
