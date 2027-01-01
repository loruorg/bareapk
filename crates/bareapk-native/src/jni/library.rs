//! `System.loadLibrary`: namespaces, `dlopen`, `JNI_OnLoad`, and the names of native methods.

use std::sync::{Arc, OnceLock};

use bareapk_vm::{Env, Global, Method, Ref};
use parking_lot::{Condvar, Mutex};

use super::{Jni, VERSION};
use crate::loan::Loan;
use crate::process::Process;
use crate::user;

/// Libraries of the platform that apps may use, as a phone lists them for each app.
const PUBLIC: &str = "libandroid.so:libaaudio.so:libamidi.so:libbinder_ndk.so:libc.so:libcamera2ndk.so:libdl.so:libEGL.so:\
libGLESv1_CM.so:libGLESv2.so:libGLESv3.so:libicu.so:libicui18n.so:libicuuc.so:libjnigraphics.so:liblog.so:libm.so:\
libmediandk.so:libnativehelper.so:libnativewindow.so:libneuralnetworks.so:libOpenMAXAL.so:libOpenSLES.so:libRS.so:\
libstdc++.so:libsync.so:libvulkan.so:libwebviewchromium_plat_support.so:libz.so";
/// Folders whose libraries an app may load by their path.
const PERMITTED: &str = "/data:/mnt/expand";

const RTLD_NOW: u64 = 2;
const USE_NAMESPACE: u64 = 0x200;
/// Only what is in the search path, in the permitted folders or in a linked namespace.
const ISOLATED: u64 = 1;
/// Code that belongs to no library looks here too.
const ANONYMOUS: u64 = 0x1000_0000;

struct Library {
    path: String,
    loader: Arc<Global>,
    /// The answer of `dlopen`.
    handle: OnceLock<u64>,
    /// The thread that runs `JNI_OnLoad`, and then whether it went well.
    state: Mutex<(i32, Option<bool>)>,
    done: Condvar,
}

/// A class loader with its namespace in the linker.
struct Namespace {
    loader: Arc<Global>,
    address: u64,
}

#[derive(Default)]
pub struct Libraries {
    all: Mutex<Vec<Arc<Library>>>,
    namespaces: Mutex<Vec<Namespace>>,
    /// Folders with libraries of all loaders, for a linker without namespaces.
    folders: Mutex<String>,
}

/// A text in memory of the guest for the time of a call.
fn lend(process: &Arc<Process>, text: &str) -> Result<Loan, String> {
    process.lend_text(text).map_err(|e| format!("no memory for a text: {e}"))
}

/// Calls a function of the platform's libraries.
pub(super) fn platform(
    process: &Arc<Process>,
    env: &Env,
    library: &str,
    name: &str,
    arguments: &[u64],
) -> Result<u64, String> {
    let thread = super::guest_thread(process).map_err(|e| e.to_string())?;
    // SAFETY: the pointer is that of the innermost user, who waits for this call.
    let f = unsafe { (*thread).system_symbol(library, name) }.map_err(|e| e.to_string())?;
    let setup = |w: &mut super::Writer<'_>| arguments.iter().for_each(|a| w.integer(*a));
    super::run(process, env, f, setup, None).map(|r| r.first).map_err(|t| env.describe(env.catch(t)))
}

fn dl_error(process: &Arc<Process>, env: &Env) -> String {
    match platform(process, env, "libdl.so", "dlerror", &[]) {
        Ok(at) if at != 0 => {
            user::text(at).map_or_else(|e| e.to_string(), |t| String::from_utf8_lossy(&t).into_owned())
        }
        Ok(_) => "dlopen failed without a reason".to_owned(),
        Err(e) => e,
    }
}

impl Libraries {
    /// The namespace of a class loader. Libraries of different apps and plug-ins do not see each other. The linker for guests
    /// with 32 bits is from before this rule. There all libraries are in one, and the answer is 0.
    fn namespace(&self, process: &Arc<Process>, env: &Env, loader: Ref) -> Result<u64, String> {
        if let Some(n) = self.namespaces.lock().iter().find(|n| n.loader.get(env) == loader) {
            return Ok(n.address);
        }
        let failed = |t| env.describe(env.catch(t));
        let class = env.find_class("dalvik/system/BaseDexClassLoader").map_err(failed)?;
        let mut search = String::new();
        if env.is_instance(loader, class) {
            let path: Ref =
                env.call(loader, "getLdLibraryPath", "()Ljava/lang/String;", ()).map_err(failed)?;
            if !path.is_null() {
                search = env.string(path).map_err(failed)?;
            }
        }
        if !process.abi().is_wide() {
            // The folders of all loaders. The first one wins where two have the same library.
            let known = self.folders.lock().clone();
            let all = if known.is_empty() { search } else { format!("{known}:{search}") };
            let text = lend(process, &all)?;
            platform(process, env, "libdl.so", "android_update_LD_LIBRARY_PATH", &[text.address()])?;
            *self.folders.lock() = all;
            self.namespaces.lock().push(Namespace { loader: Arc::new(env.global(loader)), address: 0 });
            return Ok(0);
        }
        let number = self.namespaces.lock().len() + 1;
        let name = lend(process, &format!("clns-{number}"))?;
        let search = lend(process, &search)?;
        let (permitted, public) = (lend(process, PERMITTED)?, lend(process, PUBLIC)?);
        let kind = ISOLATED | if number == 1 { ANONYMOUS } else { 0 };
        let arguments = [name.address(), 0, search.address(), kind, permitted.address(), 0];
        let address = platform(process, env, "libdl_android.so", "android_create_namespace", &arguments)?;
        if address == 0 {
            return Err(dl_error(process, env));
        }
        let arguments = [address, 0, public.address()];
        if platform(process, env, "libdl_android.so", "android_link_namespaces", &arguments)? & 1 == 0 {
            return Err(dl_error(process, env));
        }
        self.namespaces.lock().push(Namespace { loader: Arc::new(env.global(loader)), address });
        Ok(address)
    }

    /// Loads a library for the classes of a loader. The error is the text of an `UnsatisfiedLinkError`.
    pub fn load(
        &self,
        jni: &Jni,
        process: &Arc<Process>,
        env: &Env,
        path: &str,
        loader: Ref,
    ) -> Result<(), String> {
        let me = process.os().task().tid();
        let library = {
            let mut all = self.all.lock();
            if let Some(known) = all.iter().find(|l| l.path == path).cloned() {
                drop(all);
                return known.wait(env, loader, me);
            }
            let library = Arc::new(Library {
                path: path.to_owned(),
                loader: Arc::new(env.global(loader)),
                handle: OnceLock::new(),
                state: Mutex::new((me, None)),
                done: Condvar::new(),
            });
            all.push(library.clone());
            library
        };
        let result = self.open(jni, process, env, &library);
        if result.is_err() {
            // The next try begins again.
            self.all.lock().retain(|l| !Arc::ptr_eq(l, &library));
        }
        library.state.lock().1 = Some(result.is_ok());
        library.done.notify_all();
        result
    }

    /// Forgets the libraries whose paths `is_gone` picks, so that another class loader can load them. Their code stays, because
    /// threads can still run it. The next loader has a namespace of its own, and with it a new copy. The linker for guests with 32
    /// bits gives the old one again.
    pub fn forget(&self, is_gone: impl Fn(&str) -> bool) {
        self.all.lock().retain(|library| !is_gone(&library.path));
    }

    /// Opens a library in the namespace of a loader. Returns the answer of `dlopen`.
    fn open_file(&self, process: &Arc<Process>, env: &Env, path: &str, loader: Ref) -> Result<u64, String> {
        let namespace = self.namespace(process, env, loader)?;
        let path = lend(process, path)?;
        if !process.abi().is_wide() {
            let handle = platform(process, env, "libdl.so", "dlopen", &[path.address(), RTLD_NOW])?;
            return if handle == 0 { Err(dl_error(process, env)) } else { Ok(handle) };
        }
        // `android_dlextinfo`: flags, a reserved range, two descriptors, an offset, the namespace.
        let extra = Box::new([USE_NAMESPACE, 0, 0, u64::MAX, 0, namespace]);
        let arguments = [path.address(), RTLD_NOW, extra.as_ptr() as u64];
        let handle = platform(process, env, "libdl.so", "android_dlopen_ext", &arguments)?;
        if handle == 0 { Err(dl_error(process, env)) } else { Ok(handle) }
    }

    /// The address of a function, without `JNI_OnLoad`.
    pub fn symbol(
        &self,
        process: &Arc<Process>,
        env: &Env,
        path: &str,
        loader: Ref,
        function: &str,
    ) -> Result<u64, String> {
        // A library that is there already is only counted once more.
        let handle = self.open_file(process, env, path, loader)?;
        symbol(process, env, handle, function)
    }

    fn open(&self, jni: &Jni, process: &Arc<Process>, env: &Env, library: &Library) -> Result<(), String> {
        let handle = self.open_file(process, env, &library.path, library.loader.get(env))?;
        let _ = library.handle.set(handle);
        let on_load = symbol(process, env, handle, "JNI_OnLoad")?;
        if on_load == 0 {
            return Ok(());
        }
        let vm = jni.rt.java_vm.get().copied().unwrap_or(0);
        let setup = |w: &mut super::Writer<'_>| [vm, 0].iter().for_each(|a| w.integer(*a));
        let before = env.locals().len();
        let result = super::run(process, env, on_load, setup, Some(library.loader.clone()));
        env.locals().truncate(before);
        // An exception goes on to the caller of `loadLibrary`.
        let version = match result {
            Ok(r) => r.first as u32,
            Err(t) => return Err(env.describe(env.catch(t))),
        };
        if matches!(version, 0x0001_0002 | 0x0001_0004 | VERSION) {
            return Ok(());
        }
        if version as i32 == -1 {
            return Err(format!("JNI_ERR returned from JNI_OnLoad in \"{}\"", library.path));
        }
        Err(format!("Bad JNI version returned from JNI_OnLoad in \"{}\": {version}", library.path))
    }

    /// The guest function of a native method, from the libraries of its class loader.
    pub fn find(&self, process: &Arc<Process>, env: &Env, method: &Method) -> Option<u64> {
        let loader = env.loader_of(method.class());
        let (short, long) = names(&method.class().name(), &method.name(), &method.descriptor());
        let all: Vec<_> = self.all.lock().iter().filter(|l| l.loader.get(env) == loader).cloned().collect();
        for library in all {
            let Some(handle) = library.handle.get() else { continue };
            for name in [&short, &long] {
                if let Ok(f) = symbol(process, env, *handle, name)
                    && f != 0
                {
                    return Some(f);
                }
            }
        }
        None
    }
}

/// Changes the list of variables that the C library has.
pub(super) fn set_variable(
    process: &Arc<Process>,
    env: &Env,
    name: &str,
    value: Option<&str>,
) -> Result<(), String> {
    let name = lend(process, name)?;
    match value {
        Some(value) => {
            let value = lend(process, value)?;
            platform(process, env, "libc.so", "setenv", &[name.address(), value.address(), 1])?;
        }
        None => {
            platform(process, env, "libc.so", "unsetenv", &[name.address()])?;
        }
    }
    Ok(())
}

fn symbol(process: &Arc<Process>, env: &Env, handle: u64, name: &str) -> Result<u64, String> {
    let name = lend(process, name)?;
    platform(process, env, "libdl.so", "dlsym", &[handle, name.address()])
}

impl Library {
    /// Another thread loads it, or it is there already.
    fn wait(&self, env: &Env, loader: Ref, me: i32) -> Result<(), String> {
        if self.loader.get(env) != loader {
            return Err(format!(
                "Shared library \"{}\" already opened by another ClassLoader. It cannot be opened twice",
                self.path
            ));
        }
        let ok = env.blocking(|| {
            let mut state = self.state.lock();
            while state.1.is_none() && state.0 != me {
                self.done.wait(&mut state);
            }
            // The library loads itself again in its `JNI_OnLoad`.
            state.1.unwrap_or(true)
        });
        if ok { Ok(()) } else { Err(format!("JNI_OnLoad of \"{}\" has failed before", self.path)) }
    }
}

/// The two names that the function of a native method can have. The longer one has the types of the parameters.
fn names(class: &str, method: &str, descriptor: &str) -> (String, String) {
    let short = format!("Java_{}_{}", mangle(&class.replace('.', "/")), mangle(method));
    let parameters = descriptor.strip_prefix('(').and_then(|d| d.split_once(')')).map_or("", |d| d.0);
    let long = format!("{short}__{}", mangle(parameters));
    (short, long)
}

fn mangle(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for unit in name.encode_utf16() {
        match unit as u8 as char {
            c if unit < 0x80 && c.is_ascii_alphanumeric() => out.push(c),
            '/' if unit < 0x80 => out.push('_'),
            '_' if unit < 0x80 => out += "_1",
            ';' if unit < 0x80 => out += "_2",
            '[' if unit < 0x80 => out += "_3",
            _ => out += &format!("_0{unit:04x}"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_functions_follow_the_rules() {
        let (short, long) = names("com.example.My_Class$In", "größe", "(I[Ljava/lang/String;)J");
        assert_eq!(short, "Java_com_example_My_1Class_00024In_gr_000f6_000dfe");
        assert_eq!(long, format!("{short}__I_3Ljava_lang_String_2"));
        assert_eq!(names("A", "b", "()V").1, "Java_A_b__");
    }
}
