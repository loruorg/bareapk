//! A platform whose DEX files do not have the code of their methods.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use bareapk_dex::parts;
use bareapk_vm::{Attached, Env, Options, Ref, Registry, Thrown, Vm};

/// A folder that is removed at the end.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const LIB: &str = "framework/core-oj.dex";

/// The boot files of a platform in a folder of their own. [`LIB`] has only the code that is to be kept. The other files stay
/// where they are.
fn cut(image: &Path, name: &str, keep: impl Fn(u32) -> bool) -> (Folder, BTreeMap<u32, Vec<u8>>) {
    let folder = Folder(std::env::temp_dir().join(format!("bareapk-{name}-{}", std::process::id())));
    std::fs::create_dir_all(folder.0.join("framework")).unwrap();
    let list = std::fs::read_to_string(image.join("framework/boot.json")).unwrap();
    let place = image.to_str().unwrap().replace('\\', "/");
    let list = list.replace("\"framework/", &format!("\"{place}/framework/"));
    let list = list.replace(&format!("{place}/{LIB}"), LIB);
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
