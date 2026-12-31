//! Resources of the platform's JARs, for `java.lang.VMClassLoader`. The image has those of all JARs in one file. Each class
//! loader asks here first, nearly always for something that is not there, so Java code opens the file only for the others.

use std::sync::{Arc, OnceLock};

use bareapk_os::Os;

use super::zipfile::Zip;
use crate::object::Ref;
use crate::{Env, Global, Registry, Thrown};

const FILE: &str = "/system/framework/resources.jar";

struct Resources {
    /// None if the platform has no such file.
    zip: Option<Zip>,
    /// The `ClassPathURLStreamHandler` of the file, which makes the addresses.
    handler: OnceLock<Global>,
}

impl Resources {
    fn open(os: &Arc<Os>) -> Resources {
        Resources { zip: Zip::open(os, FILE).ok(), handler: OnceLock::new() }
    }

    /// Like `ZipFile.getEntry`, which also finds a folder without the slash at its end.
    fn has(&self, name: &str) -> bool {
        let has = |name: &str| self.zip.as_ref().is_some_and(|zip| zip.has(name));
        has(name) || has(&format!("{name}/"))
    }
}

/// The address of a resource, or null.
fn find(env: &Env, name: Ref) -> Result<Ref, Thrown> {
    let resources = env.vm().extension_or(|| env.blocking(|| Resources::open(env.vm().os())));
    if !resources.has(&env.string(name)?) {
        return Ok(Ref::NULL);
    }
    let handler = match resources.handler.get() {
        Some(handler) => handler.get(env),
        None => {
            let class = "libcore/io/ClassPathURLStreamHandler";
            let made = env.new_object(class, "(Ljava/lang/String;)V", (env.new_string(FILE)?,))?;
            // Another thread can have been first. Then this one works as well.
            let _ = resources.handler.set(env.global(made));
            made
        }
    };
    env.call(handler, "getEntryUrlOrNull", "(Ljava/lang/String;)Ljava/net/URL;", (name,))
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("java/lang/VMClassLoader")
        // The Java code would open all of them when the first class loader looks for a class.
        .method("getBootClassPathEntries", "()[Ljava/lang/String;", |env: &Env| {
            env.new_string_array::<&str>(&[])
        })
        .replace("getResource", "(Ljava/lang/String;)Ljava/net/URL;", find)
        .replace("getResources", "(Ljava/lang/String;)Ljava/util/List;", |env: &Env, name: Ref| {
            let list = env.new_object("java/util/ArrayList", "()V", ())?;
            if let Some(url) = find(env, name)?.non_null() {
                env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (url,))?;
            }
            Ok::<_, Thrown>(list)
        });
}
