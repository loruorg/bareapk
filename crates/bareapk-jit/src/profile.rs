//! Which methods are worth machine code before they run, as a list that people can read.
//!
//! A line that starts with a descriptor names a class, and the lines behind it, which start with a space, name its methods:
//!
//! ```text
//! Ljava/lang/String;
//!  equals(Ljava/lang/Object;)Z
//! ```
//!
//! A class can come several times, because the code of the methods goes into memory in the order of the list, and methods
//! that most programs use come first. Lines that start with `#` are for people.

use std::collections::BTreeMap;

use bareapk_vm::{Env, Method, Ref, Vm};

/// The list for the platform, from runs of many apps. `cargo xtask profile` makes it.
pub const PLATFORM: &str = include_str!("platform.txt");

/// The methods of a list that exist and run bytecode, in the order of the list. Other versions of the platform lack some.
/// `loader` is a `java.lang.ClassLoader`, or null for the platform. Classes are linked, and no static initializer runs.
pub fn methods(env: &Env, loader: Ref, list: &str) -> Vec<&'static Method> {
    let mut found = Vec::new();
    let mut class = None;
    for line in list.lines().filter(|l| !l.starts_with('#')) {
        match line.strip_prefix(' ') {
            None => class = env.link_class(loader, line),
            Some(method) => {
                let Some((name, descriptor)) = method.find('(').map(|at| method.split_at(at)) else {
                    continue;
                };
                found.extend(class.and_then(|c| env.vm().bytecode_of(c, name, descriptor)));
            }
        }
    }
    found
}

/// The list of all methods that the interpreter has noted, with their counts in front of the names. The platform's methods are
/// in the first one, and those of the app in the second one.
pub fn noted(vm: &Vm) -> [String; 2] {
    let mut lists = [const { BTreeMap::<String, Vec<String>>::new() }; 2];
    for (method, count) in vm.noted_methods() {
        let class = method.class();
        let list = &mut lists[usize::from(!class.is_from_platform())];
        let line = format!(" {count} {}{}\n", method.name(), method.descriptor());
        list.entry(String::from_utf8_lossy(class.descriptor()).into_owned()).or_default().push(line);
    }
    lists.map(|l| l.into_iter().map(|(class, methods)| format!("{class}\n{}", methods.concat())).collect())
}
