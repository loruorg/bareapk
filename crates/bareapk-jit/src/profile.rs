//! Which methods are worth machine code before they run, as a list that people can read.
//!
//! A line that starts with a descriptor names a class, and the lines behind it, which start with a space, name its methods:
//!
//! ```text
//! Ljava/lang/String;
//!  equals(Ljava/lang/Object;)Z
//! ```
//!
//! A line with two spaces tells what earlier code of the method has seen at a call: the position of the call, the methods that
//! are inside of each other there if the call is in one that became a part, and the classes of the objects:
//!
//! ```text
//!   12 = Ljava/util/ArrayList;
//!   20 Ljava/util/Objects;->equals(Ljava/lang/Object;Ljava/lang/Object;)Z@5 = Ljava/lang/String; Ljava/lang/Integer;
//! ```
//!
//! `  often` stands for a method that has run often and calls nothing whose target depends on an object.
//!
//! A class can come several times, because the code of the methods goes into memory in the order of the list, and methods
//! that most programs use come first. Lines that start with `#` are for people.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write;
use std::sync::Arc;

use bareapk_vm::compiled::Path;
use bareapk_vm::{Class, Env, Method, Ref, Vm};

/// The list for the platform, from runs of many apps. `cargo xtask profile` makes it.
pub const PLATFORM: &str = include_str!("platform.txt");

/// Tells that a method has run often when there is nothing else to tell.
const OFTEN: &str = "often";

/// The classes of the objects of calls, by the place of the call.
pub type Feedback = HashMap<Path, Vec<&'static Class>>;

/// What a list says, as far as this version of the platform and of the app has it.
#[derive(Default)]
pub struct Listed {
    /// Methods that run bytecode, in the order of the list.
    pub methods: Vec<&'static Method>,
    /// What their code has seen, by the numbers of the methods. Only methods that ran often are here.
    pub seen: HashMap<u32, Arc<Feedback>>,
}

/// Links and finds a class by its descriptor. No static initializer runs.
pub type FindClass<'a> = &'a dyn Fn(&str) -> Option<&'static Class>;

/// Finds what a list names.
pub fn read(env: &Env, find: FindClass<'_>, list: &str) -> Listed {
    let mut found = Listed::default();
    let mut classes: HashMap<&str, Option<&'static Class>> = HashMap::new();
    let mut class_of = |name| *classes.entry(name).or_insert_with(|| find(name));
    let method_of = |class: Option<&'static Class>, text: &str| {
        let (name, descriptor) = text.split_at(text.find('(')?);
        env.vm().bytecode_of(class?, name, descriptor)
    };
    let mut class: Option<&'static Class> = None;
    let mut method: Option<&'static Method> = None;
    let mut seen: Option<Feedback> = None;
    let mut there = HashSet::new();
    let mut keep = |method: Option<&'static Method>, seen: &mut Option<Feedback>| {
        let seen = seen.take();
        // Lists of several runs can follow each other. The first one with a method counts.
        if let Some(m) = method.filter(|m| there.insert(m.number())) {
            found.methods.push(m);
            found.seen.extend(seen.map(|s| (m.number(), Arc::new(s))));
        }
    };
    for line in list.lines().filter(|l| !l.starts_with('#')) {
        if let Some(call) = line.strip_prefix("  ") {
            let Some(outer) = method else { continue };
            let seen = seen.get_or_insert_default();
            if call == OFTEN {
                continue;
            }
            let mut one = || {
                let (path, names) = call.split_once(" = ")?;
                let mut steps = path.split(' ');
                let mut path: Path = vec![(outer.number(), steps.next()?.parse().ok()?)];
                for step in steps {
                    let (name, pc) = step.rsplit_once('@')?;
                    let (class, name) = name.split_once("->")?;
                    path.push((method_of(class_of(class), name)?.number(), pc.parse().ok()?));
                }
                Some((path, names.split(' ').map(&mut class_of).collect::<Option<_>>()?))
            };
            // A class or method that is gone cannot come again.
            seen.extend(one());
        } else if let Some(name) = line.strip_prefix(' ') {
            keep(method, &mut seen);
            method = method_of(class, name);
        } else {
            keep(method.take(), &mut seen);
            class = class_of(line);
        }
    }
    keep(method, &mut seen);
    found
}

/// The methods of a list that exist and run bytecode, in its order. `loader` is a `java.lang.ClassLoader`, or null for the
/// platform.
pub fn methods(env: &Env, loader: Ref, list: &str) -> Vec<&'static Method> {
    read(env, &|name| env.link_class(loader, name), list).methods
}

fn descriptor(class: &Class) -> String {
    String::from_utf8_lossy(class.descriptor()).into_owned()
}

/// Writes a list with these methods and what their code has seen, the reverse of [`read`]. Collections go on meanwhile.
pub fn write(env: &Env, methods: &[&'static Method], seen: &HashMap<u32, Arc<Feedback>>) -> String {
    let all = env.vm().linked_methods();
    env.safepoint();
    let known: HashMap<u32, &Method> = all.into_iter().map(|m| (m.number(), m)).collect();
    let (mut out, mut class) = (String::new(), None);
    // Newer DEX files can have spaces in names, and this format cannot.
    let is_plain = |m: &Method| !m.name().contains(' ') && !descriptor(m.class()).contains(' ');
    for m in methods.iter().filter(|m| is_plain(m)) {
        env.safepoint();
        if class != Some(m.class().number()) {
            class = Some(m.class().number());
            out += &descriptor(m.class());
            out.push('\n');
        }
        // Writing to a string cannot fail.
        let _ = writeln!(out, " {}{}", m.name(), m.descriptor());
        let Some(calls) = seen.get(&m.number()) else { continue };
        let names_only = out.len();
        let mut calls: Vec<_> = calls.iter().collect();
        calls.sort_unstable_by_key(|c| c.0);
        for (path, classes) in calls.into_iter().filter(|c| !c.1.is_empty()) {
            let mut line = format!("  {}", path[0].1);
            let inner =
                path[1..].iter().map(|(number, pc)| Some((known.get(number).filter(|m| is_plain(m))?, pc)));
            for step in inner.collect::<Option<Vec<_>>>().into_iter().flatten() {
                let (m, pc) = step;
                let _ = write!(line, " {}->{}{}@{pc}", descriptor(m.class()), m.name(), m.descriptor());
            }
            // A path that names only a part of the methods would be another one.
            if line.matches("->").count() == path.len() - 1 {
                let names: Vec<String> = classes.iter().map(|c| descriptor(c)).collect();
                let _ = writeln!(out, "{line} = {}", names.join(" "));
            }
        }
        if out.len() == names_only {
            let _ = writeln!(out, "  {OFTEN}");
        }
    }
    out
}

/// The list of all methods that the interpreter has noted, with their counts in front of the names. The platform's methods are
/// in the first one, and those of the app in the second one.
pub fn noted(vm: &Vm) -> [String; 2] {
    let mut lists = [const { BTreeMap::<String, Vec<String>>::new() }; 2];
    for (method, count) in vm.noted_methods() {
        let class = method.class();
        let list = &mut lists[usize::from(!class.is_from_platform())];
        let line = format!(" {count} {}{}\n", method.name(), method.descriptor());
        list.entry(descriptor(class)).or_default().push(line);
    }
    lists.map(|l| l.into_iter().map(|(class, methods)| format!("{class}\n{}", methods.concat())).collect())
}
