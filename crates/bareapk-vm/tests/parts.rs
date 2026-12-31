//! Platforms whose first files do not have the code of all methods, or not all classes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use bareapk_dex::parts;
use bareapk_vm::image::make;
use bareapk_vm::{Attached, Env, Options, Ref, Registry, StartImages, Thrown, Vm};

/// A folder that is removed at the end.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const LIB: &str = "framework/core-oj.dex";

/// A platform in a folder of its own. All its boot files stay where they are, except `lib`, which comes from that folder.
fn platform(image: &Path, name: &str, lib: &str) -> Folder {
    let folder = Folder(std::env::temp_dir().join(format!("bareapk-{name}-{}", std::process::id())));
    std::fs::create_dir_all(folder.0.join("framework")).unwrap();
    let list = std::fs::read_to_string(image.join("framework/boot.json")).unwrap();
    let place = image.to_str().unwrap().replace('\\', "/");
    let list = list.replace("\"framework/", &format!("\"{place}/framework/"));
    let list = list.replace(&format!("{place}/{lib}"), lib);
    std::fs::write(folder.0.join("framework/boot.json"), list).unwrap();
    // The runtime reads the language data from the same folder.
    std::fs::create_dir(folder.0.join("icu")).unwrap();
    for file in std::fs::read_dir(image.join("icu")).unwrap() {
        let file = file.unwrap();
        let to = folder.0.join("icu").join(file.file_name());
        std::fs::hard_link(file.path(), &to)
            .or_else(|_| std::fs::copy(file.path(), &to).map(|_| ()))
            .unwrap();
    }
    folder
}

/// A platform where [`LIB`] has only the code that is to be kept, and the parts with the other code.
fn cut(image: &Path, name: &str, keep: impl Fn(u32) -> bool) -> (Folder, BTreeMap<u32, Vec<u8>>) {
    let folder = platform(image, name, LIB);
    let mut bytes = std::fs::read(image.join(LIB)).unwrap();
    let found = parts::cut(&mut bytes, keep).unwrap();
    std::fs::write(folder.0.join(LIB), bytes).unwrap();
    (folder, found)
}

fn start(image: &Path, folder: &Folder) -> Attached {
    let mut registry = Registry::new();
    bareapk_vm::natives::register(&mut registry);
    let os = bareapk_vm::plain_os(image, vec![]).unwrap();
    Vm::start(Options::new(folder.0.clone(), os), registry).unwrap_or_else(|e| panic!("{e}"))
}

fn text(env: &Env) -> Result<String, Thrown> {
    let list = env.new_object("java/util/ArrayList", "()V", ())?;
    for word in ["pear", "apple", "fig"] {
        env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (env.new_string(word)?,))?;
    }
    env.call_static::<()>("java/util/Collections", "sort", "(Ljava/util/List;)V", (list,))?;
    // The class has a copy of this default method of `java.util.Map`.
    let map = env.new_object("java/util/TreeMap", "()V", ())?;
    let types = "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;";
    let key = env.new_string("plum")?;
    assert_eq!(env.call::<Ref>(map, "getOrDefault", types, (key, list))?, list);
    env.string(env.call::<Ref>(list, "toString", "()Ljava/lang/String;", ())?)
}

fn check(env: &Env) {
    match text(env) {
        Ok(text) => assert_eq!(text, "[apple, fig, pear]"),
        Err(thrown) => panic!("{}", env.describe(env.catch(thrown))),
    }
}

#[test]
fn code_comes_when_a_method_runs_first() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    let (folder, found) = cut(&image, "parts", |_| false);
    let to = folder.0.join(format!("{LIB}.parts"));
    std::fs::create_dir(&to).unwrap();
    assert!(found.len() > 1);
    found.iter().for_each(|(number, part)| std::fs::write(to.join(number.to_string()), part).unwrap());
    let env = start(&image, &folder);
    check(&env);

    // The maker of a start image runs code from the parts, and none of it may be in the image.
    let os = bareapk_vm::plain_os(&image, vec![]).unwrap();
    let mut options = Options::new(folder.0.clone(), os);
    options.start_images = Some(StartImages { folder: folder.0.join("start"), target: String::new() });
    let natives = || {
        let mut registry = Registry::new();
        bareapk_vm::natives::register(&mut registry);
        registry
    };
    let made = make::make(&options, natives, &env.vm().used_classes(), &[], None);
    assert!(made.unwrap_or_else(|e| panic!("{e}")).unwrap().started > 100);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let env = Vm::start(options, natives()).unwrap_or_else(|e| panic!("{e}"));
            assert!(env.vm().has_start_image());
            check(&env);
        });
    });

    // A platform that keeps the code of the list needs no part for the same work.
    let used = env.vm().used_methods();
    let offsets = used.lines().filter_map(|line| line.strip_prefix(LIB)?.trim().parse().ok());
    let offsets: BTreeSet<u32> = offsets.collect();
    let (small, rest) = cut(&image, "used", |off| offsets.contains(&off));
    assert!(rest.values().map(Vec::len).sum::<usize>() > found.values().map(Vec::len).sum::<usize>() / 2);
    // A thread belongs to one runtime.
    std::thread::scope(|scope| {
        scope.spawn(|| check(&start(&image, &small)));
    });

    // A part that is gone ends the call and nothing else.
    std::fs::remove_dir_all(to).unwrap();
    let classes =
        ["PriorityQueue", "zip/Adler32", "concurrent/Phaser", "Formatter", "concurrent/SynchronousQueue"];
    let error = classes.iter().find_map(|class| {
        let made = env.new_object(&format!("java/util/{class}"), "()V", ());
        made.err().map(|thrown| env.describe(env.catch(thrown)))
    });
    let error = error.expect("a method that has not run before");
    assert!(error.contains("InternalError") && error.contains("core-oj.dex.parts"), "{error}");
    check(&env);
}

#[test]
fn a_class_comes_when_somebody_asks_for_it() {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return;
    };
    // The runtime itself does not need this one. It is no boot file here, and each of its packages has a line in the index.
    const LATER: &str = "framework/apache-xml.dex";
    let folder = platform(&image, "rest", LATER);
    let list = folder.0.join("framework/boot.json");
    let text = std::fs::read_to_string(&list).unwrap();
    let rows: Vec<&str> = text.split_inclusive('}').filter(|row| !row.contains(LATER)).collect();
    std::fs::write(list, rows.concat()).unwrap();
    std::fs::create_dir(folder.0.join("rest")).unwrap();
    std::fs::copy(image.join(LATER), folder.0.join("rest/7.dex")).unwrap();
    let bytes = std::fs::read(image.join(LATER)).unwrap();
    let dex = bareapk_dex::Dex::parse(&bytes).unwrap();
    let mut names: Vec<String> =
        dex.class_defs().map(|c| dex.type_name(c.class).unwrap().to_str().into_owned()).collect();
    names.iter_mut().for_each(|name| *name = name[1..name.len() - 1].to_owned());
    let packages: BTreeSet<&str> =
        names.iter().map(|name| name.rsplit_once('/').map_or(".", |n| n.0)).collect();
    let index: String = packages.iter().map(|package| format!("{package} 7\n")).collect();
    std::fs::write(folder.0.join("rest/index"), index).unwrap();

    let env = start(&image, &folder);
    check(&env);
    assert!(names.len() > 100);
    for name in &names {
        if let Err(thrown) = env.find_class(name) {
            panic!("{name}: {}", env.describe(env.catch(thrown)));
        }
    }
    for name in ["org/apache/xml/NoSuchClass", "com/example/App"] {
        let error = env.find_class(name).err().map(|thrown| env.describe(env.catch(thrown))).unwrap();
        assert!(error.contains("ClassNotFound") || error.contains("NoClassDefFound"), "{error}");
    }
}
