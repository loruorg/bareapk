//! Makes the platform folder of the web demo out of open sources: small, for one phone in English.
//!
//! The work folder keeps the downloads and the DEX file of each class, so a second run is short. `platform` in the result is
//! the folder that the engine reads, and `--cut` takes unused code out of it. It has the folder `rest` with the DEX files of all
//! other classes, for apps that need more. `licenses` is for the web site.

mod code;
mod cut;
mod folder;
mod font;
mod icu;
mod library;
mod page;
mod reach;
mod rest;
mod sources;
mod table;

use std::path::{Path, PathBuf};

use bareapk_apk::zip::Archive;
use serde_json::json;

use crate::java_fixtures::Tools;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The place on a device that stack traces name for the classes.
const JAR: &str = "/system/framework/framework.jar";

/// Libraries that old apps name in their manifest. Such an app can be installed, and a class that is not here is missing by its
/// name.
const LIBRARIES: [&str; 4] = ["android.test.base", "android.test.mock", "android.test.runner", library::NAME];

/// The beginnings of the names of classes that an app can need at any moment, although it did not while somebody watched it: the
/// steps of its life, the report of its crash, the colors of the system bars, and what a mouse and two fingers need.
const ALWAYS: [&str; 7] = [
    "android/app/ApplicationErrorReport",
    "android/app/servertransaction/",
    "android/view/GestureDetector",
    "android/view/PointerIcon",
    "android/view/ScaleGestureDetector",
    "android/view/ViewGroup$HoverTarget",
    "android/view/ViewPropertyAnimator",
];

/// Whether a class is always in the first files. The errors of Java are too, because code that handles one names it.
fn is_always(class: &str) -> bool {
    let is_error = ["Error", "Exception"].iter().any(|end| class.ends_with(end));
    ALWAYS.iter().any(|start| class.starts_with(start)) || class.starts_with("java/") && is_error
}

const USAGE: &str = "usage: cargo xtask web-platform --all FOLDER, with all classes, to see which ones apps use,
       cargo xtask web-platform FOLDER [LIST...], where each LIST has names of classes,
       cargo xtask web-platform --cut FOLDER LIST..., where each LIST has code that apps have used, as FILE OFFSET";

pub fn run(arguments: &[String]) -> std::result::Result<(), String> {
    let result = match arguments {
        [option, folder, lists @ ..] if option == "--cut" && !lists.is_empty() => {
            cut::run(&Path::new(folder).join("platform"), lists)
        }
        [option, folder] if option == "--all" => make(Path::new(folder), None),
        [folder, lists @ ..] if !folder.starts_with('-') => make(Path::new(folder), Some(lists)),
        _ => Err(USAGE.into()),
    };
    result.map_err(|e| e.to_string())
}

/// Names of classes, one in a line, for example `java/lang/Object`. A minus in front has no meaning here.
fn read_list(text: &str) -> impl Iterator<Item = String> + '_ {
    let lines = text.lines().map(|line| line.trim().trim_start_matches('-'));
    lines.filter(|line| !line.is_empty() && !line.starts_with('#')).map(str::to_owned)
}

fn dex_names(files: &[PathBuf]) -> Vec<serde_json::Value> {
    let name =
        |path: &PathBuf| path.file_name().and_then(|name| name.to_str()).unwrap_or_default().to_owned();
    files.iter().map(|path| json!({ "file": format!("framework/{}", name(path)), "jar": JAR })).collect()
}

/// Without lists, the folder has all classes.
fn make(to: &Path, lists: Option<&[String]>) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().ok_or("xtask has no parent folder")?;
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or(root.join("target"), PathBuf::from);
    let work = target.join("web-platform");
    let (from, platform) = (work.join("sources"), to.join("platform"));
    let tools = Tools::find()?;
    let jar_file = sources::fetch(&from)?;
    let mut wanted: Vec<String> = Vec::new();
    let usual = root.join("crates/bareapk-framework/src/start/classes.txt");
    for list in lists.into_iter().flatten().map(PathBuf::from).chain([usual]) {
        let text =
            std::fs::read_to_string(&list).map_err(|e| format!("cannot read {}: {e}", list.display()))?;
        wanted.extend(read_list(&text));
    }
    if to.exists() {
        return Err(format!("{} exists already", to.display()).into());
    }
    let classes = code::Classes::make(&tools, &jar_file, &from, &work)?;
    wanted.extend(classes.names().filter(|class| is_always(class)).map(str::to_owned));
    let mut chosen = classes.close(wanted.into_iter())?;
    if lists.is_none() {
        chosen.extend(classes.names().map(str::to_owned));
    }
    println!("{} of {} classes", chosen.len(), classes.len());
    let first = chosen.iter().map(String::as_str);
    let first = classes.merge(&tools, &work, &platform.join("framework"), first)?;
    if chosen.len() < classes.len() {
        let count = rest::make(&tools, &classes, &chosen, &work, &platform.join("rest"))?;
        println!("{count} files with all other classes");
    }
    let mut late = Vec::new();
    if platform.join("rest").exists() {
        code::files(&platform.join("rest"), ".dex", &mut late)?;
    }
    let read = |files: &[PathBuf]| files.iter().map(std::fs::read).collect::<std::io::Result<Vec<_>>>();
    let code = reach::Code { first: read(&first)?, late: read(&late)? };
    folder::make(&tools, &Archive::open(&jar_file)?, &code, &from, &work, &platform)?;
    let write = |name: &str, value: &serde_json::Value| {
        folder::write(&platform.join(name), format!("{value:#}\n").as_bytes())
    };
    write("framework/boot.json", &dex_names(&first).into())?;
    library::make(&tools, &jar_file, &from, &work, &platform)?;
    let library = |name: &&str| {
        let jar = format!("/system/framework/{name}.jar");
        let files: Vec<String> =
            Some(library::file(name)).filter(|f| platform.join(f).exists()).into_iter().collect();
        json!({ "name": name, "jar": jar, "files": files })
    };
    write("framework/libraries.json", &LIBRARIES.iter().map(library).collect::<Vec<_>>().into())?;
    let mut parts = Vec::new();
    for entry in std::fs::read_dir(&platform)? {
        parts.extend(entry?.file_name().into_string());
    }
    parts.sort();
    let info = json!({
        "version": bareapk_image::FORMAT,
        "rules": bareapk_image::RULES,
        "api": 34,
        "release": "14",
        "security_patch": "2023-11-05",
        "abis": ["arm64-v8a"],
        // A folder from a system image has `packages` in place of them.
        "sources": sources::names(),
        "parts": parts,
    });
    write("image.json", &info)?;
    page::make(&from, &to.join("licenses"))
}
