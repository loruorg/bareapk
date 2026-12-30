//! Libraries of the platform whose functions are in this program.
//!
//! Apps link with `libandroid.so`, `libEGL.so` and others. On a phone, dozens of other libraries stand behind them. Here the
//! guest gets a small library in the place of each, which has every name of the original. A function either leads to the host,
//! or is reported as missing when somebody calls it, and returns zero.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use bareapk_os::SockAddr;
use bareapk_os::abi::{AF_UNIX, SOCK_CLOEXEC, SOCK_STREAM};
use parking_lot::{Mutex, RwLock};

use crate::abi::{Abi, Reader};
use crate::elf::Builder;
use crate::elf::exports::{self, Exports, Variable};
use crate::loan::Loan;
use crate::process::{HostFunction, NativeError, Process};
use crate::thread::{Exit, Thread};

/// Libraries that apps may use and that need more than the C library.
const HOSTED: [&str; 16] = [
    "libandroid.so",
    "libEGL.so",
    "libGLESv1_CM.so",
    "libGLESv2.so",
    "libGLESv3.so",
    "libOpenSLES.so",
    "libaaudio.so",
    "libamidi.so",
    "libbinder_ndk.so",
    "libcamera2ndk.so",
    "libjnigraphics.so",
    "libmediandk.so",
    "libnativewindow.so",
    "libneuralnetworks.so",
    "libsync.so",
    "libvulkan.so",
];
/// Libraries that the image does not have, with those that need them and can run as they are otherwise.
const ABSENT: [(&str, &[&str]); 1] =
    [("libbase.so", &["libicuuc.so", "libicui18n.so", "libicu.so", "libandroidicu.so", "liblog.so"])];
const LIB64: &str = "/system/lib64";

/// Code for all names of a library that have none of their own. It gets the place of the name among them, and the name.
/// The result is false when it does not know the name either.
type Rest = Box<dyn Fn(&mut Thread, usize, &str) -> Result<bool, Exit> + Send + Sync>;

/// Functions of the host for one library of the platform.
pub struct HostLibrary {
    name: String,
    functions: BTreeMap<String, HostFunction>,
    pointers: BTreeMap<String, Vec<u8>>,
    rest: Option<Rest>,
    /// Functions that nobody has written.
    names: Vec<String>,
    /// Hears that the guest opens the library.
    opened: Option<Box<dyn FnOnce() + Send>>,
}

impl HostLibrary {
    /// `name` is that of the file, such as `libEGL.so`.
    pub fn new(name: &str) -> HostLibrary {
        HostLibrary {
            name: name.to_owned(),
            functions: BTreeMap::new(),
            pointers: BTreeMap::new(),
            rest: None,
            names: Vec::new(),
            opened: None,
        }
    }

    /// Adds a function. It takes its arguments from the thread, with [`Thread::argument`] and [`Thread::float_argument`], and
    /// gives its result to [`Thread::give`].
    pub fn function(
        mut self,
        name: &str,
        f: impl Fn(&mut Thread) -> Result<(), Exit> + Send + Sync + 'static,
    ) -> HostLibrary {
        self.functions.insert(name.to_owned(), Box::new(f));
        self
    }

    /// Adds code for all names of the original library that get no function of their own. It gets the place of the name among
    /// them, which stays the same, and the name. When it returns false, the function is reported as missing.
    ///
    /// Use this for a large library: a function costs nothing before its first call.
    pub fn rest(
        mut self,
        f: impl Fn(&mut Thread, usize, &str) -> Result<bool, Exit> + Send + Sync + 'static,
    ) -> HostLibrary {
        self.rest = Some(Box::new(f));
        self
    }

    /// Runs `f` once, when the guest opens the library: for work that takes long and that its functions will need. The guest
    /// waits for `f`.
    pub fn opened(mut self, f: impl FnOnce() + Send + 'static) -> HostLibrary {
        self.opened = Some(Box::new(f));
        self
    }

    /// Adds functions without code, for a library that the image may not have. A call is reported and returns zero.
    pub fn names(mut self, names: impl IntoIterator<Item = String>) -> HostLibrary {
        self.names.extend(names);
        self
    }

    /// Adds a variable that points at these bytes. The original has it empty when the bytes are in another library.
    pub fn pointer(mut self, name: &str, bytes: &[u8]) -> HostLibrary {
        self.pointers.insert(name.to_owned(), bytes.to_owned());
        self
    }
}

/// What is known about the libraries of the host.
#[derive(Default)]
pub(crate) struct Hosted {
    /// Addresses of functions by the name of their library.
    functions: RwLock<HashMap<(String, String), u64>>,
    originals: Mutex<HashMap<String, Original>>,
}

/// The files of a library in the image.
#[derive(Clone)]
struct Original {
    own: Option<PathBuf>,
    /// A newer one for another processor type.
    newer: Option<PathBuf>,
}

impl Original {
    fn is_there(&self) -> bool {
        self.own.is_some() || self.newer.is_some()
    }
}

/// The code of one function, which leads to a function of the host. That one finds the index with [`index`].
fn stub(abi: Abi, index: u16, address: u64) -> Vec<u8> {
    let index = index as u32;
    match abi {
        // `movz x17, #index; ldr x16, address; br x16; nop; address`.
        Abi::Arm64 => {
            let code = [0xd280_0011 | index << 5, 0x5800_0070, 0xd61f_0200, 0xd503_201f];
            [code.map(u32::to_le_bytes).concat(), address.to_le_bytes().to_vec()].concat()
        }
        // `mov r10d, index; jmp [address]; nop; address`.
        Abi::X86_64 => {
            let mut code = vec![0x41, 0xba];
            code.extend(index.to_le_bytes());
            code.extend([0xff, 0x25, 4, 0, 0, 0, 0x0f, 0x1f, 0x40, 0]);
            code.extend(address.to_le_bytes());
            code
        }
        // `movw ip, #index; ldr pc, address; address; nop`.
        Abi::Arm32 => {
            let movw = 0xe300_c000 | (index & 0xf000) << 4 | index & 0xfff;
            [movw, 0xe51f_f004, address as u32, 0xe320_f000].map(u32::to_le_bytes).concat()
        }
    }
}

/// The index that [`stub`] has left.
fn index(t: &Thread) -> usize {
    let register = match t.abi() {
        Abi::Arm64 => 17,
        Abi::X86_64 => 10,
        Abi::Arm32 => 12,
    };
    t.cpu.x[register] as usize
}

impl Process {
    /// Puts the libraries of the host into the file system of the guest. Everything that `given` lacks is reported when it is
    /// called. This must happen before the guest loads one of them. Each library is made when the guest opens it.
    pub fn add_libraries(self: &Arc<Process>, given: Vec<HostLibrary>) -> Result<(), NativeError> {
        let mut given: HashMap<String, HostLibrary> =
            given.into_iter().map(|l| (l.name.clone(), l)).collect();
        for name in HOSTED {
            let library = given.remove(name).unwrap_or_else(|| HostLibrary::new(name));
            let original = self.original(name);
            if original.is_there() || !library.functions.is_empty() || !library.names.is_empty() {
                self.add_library(library, move |p| p.names_of(&original))?;
            }
        }
        for library in given.into_values() {
            self.add_library(library, |_| Ok(Exports::default()))?;
        }
        for (name, users) in ABSENT {
            if !self.original(name).is_there() {
                let users: Vec<Original> = users.iter().map(|user| self.original(user)).collect();
                self.add_library(HostLibrary::new(name), move |p| p.wanted_by(&users))?;
            }
        }
        Ok(())
    }

    /// The names that libraries want from others, and that no library has which they need.
    fn wanted_by(&self, users: &[Original]) -> Result<Exports, NativeError> {
        let mut wanted = BTreeSet::new();
        for user in users.iter().filter(|u| u.is_there()) {
            let e = self.names_of(user)?;
            let mut own: BTreeSet<String> = e.wanted.into_iter().collect();
            for n in e.needed {
                let there = self.names_of(&self.original(&n))?;
                for name in there.functions.iter().chain(there.variables.iter().map(|v| &v.name)) {
                    own.remove(name);
                }
            }
            wanted.extend(own);
        }
        Ok(Exports { functions: wanted.into_iter().collect(), ..Exports::default() })
    }

    /// The library through which the C library finds the service for name lookups. Without it, `getaddrinfo` would send its own
    /// questions to a name server.
    pub(crate) fn add_name_service(self: &Arc<Process>) -> Result<(), NativeError> {
        let open = self.add_function(Box::new(|t| {
            let os = t.os().clone();
            let opened = os.socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0).and_then(|fd| {
                let to = SockAddr::unix_path("/dev/socket/dnsproxyd");
                os.connect(fd, &to).map(|()| fd).inspect_err(|_| {
                    let _ = os.close(fd);
                })
            });
            t.give(opened.unwrap_or(-1) as i64 as u64);
            Ok(())
        }))?;
        let library =
            HostLibrary::new("libnetd_client.so").function("netdClientInitDnsOpenProxy", move |t| {
                // The argument is the place for the address of the function.
                let _ = t.write_address(t.argument(0), open);
                Ok(())
            });
        self.add_library(library, |_| Ok(Exports::default()))
    }

    /// Where a library is in the image, or where it was before one of the host took its place.
    fn original(&self, name: &str) -> Original {
        let mut known = self.hosted.originals.lock();
        let find = |folder: &str| self.os().host_path(format!("{folder}/{name}")).filter(|p| p.is_file());
        let original = known.entry(name.to_owned()).or_insert_with(|| {
            let folder = self.abi().library_folder();
            // The libraries for 32-bit Arm are old, so names that came later are taken from those of the platform for another
            // type.
            let newer = if self.abi().is_wide() { None } else { find(LIB64) };
            Original { own: find(folder), newer }
        });
        original.clone()
    }

    /// The names of a library in the image. An absent one has none.
    fn names_of(&self, original: &Original) -> Result<Exports, NativeError> {
        let read = |path: &Option<PathBuf>| -> Result<Exports, NativeError> {
            let Some(path) = path else { return Ok(Exports::default()) };
            let bad = |reason: String| NativeError::Platform { path: path.display().to_string(), reason };
            let bytes = std::fs::read(path).map_err(|e| bad(e.to_string()))?;
            exports::read(&bytes).map_err(|e| bad(e.to_string()))
        };
        let (mut all, newer) = (read(&original.own)?, read(&original.newer)?);
        let known: HashSet<String> =
            all.functions.iter().chain(all.variables.iter().map(|v| &v.name)).cloned().collect();
        all.functions.extend(newer.functions.into_iter().filter(|f| !known.contains(f)));
        for mut v in newer.variables.into_iter().filter(|v| !known.contains(&v.name)) {
            // An address has another size here.
            if v.target.is_some() {
                v.content.truncate(self.abi().word() as usize);
            }
            all.variables.push(v);
        }
        Ok(all)
    }

    /// Puts a library into the file system, which is made when the guest opens it. `names` finds those of the original.
    fn add_library(
        self: &Arc<Process>,
        library: HostLibrary,
        names: impl FnOnce(&Process) -> Result<Exports, NativeError> + Send + 'static,
    ) -> Result<(), NativeError> {
        let path = format!("{}/{}", self.abi().library_folder(), library.name);
        let process = Arc::downgrade(self);
        let name = library.name.clone();
        let make = move || {
            let Some(p) = process.upgrade() else { return Vec::new() };
            let made = names(&p).and_then(|names| p.make_library(library, names));
            made.unwrap_or_else(|e| {
                // The linker says that the empty file is no library.
                p.note_missing(format!("{name}: {e}"));
                Vec::new()
            })
        };
        Ok(self.os().add_late_file(&path, make, 0o644)?)
    }

    fn make_library(&self, library: HostLibrary, original: Exports) -> Result<Vec<u8>, NativeError> {
        let HostLibrary { name, functions, pointers, rest, names, opened } = library;
        if let Some(opened) = opened {
            opened();
        }
        let abi = self.abi();
        let mut b = Builder::new(abi.machine());
        b.soname = Some(name.clone());
        b.needed = vec!["libc.so".to_owned()];
        let all: BTreeSet<String> = original.functions.into_iter().chain(names).collect();
        let missing: Vec<String> = all.into_iter().filter(|f| !functions.contains_key(f)).collect();
        let names = Arc::new(missing);
        let library = name.clone();
        let known = names.clone();
        let report = self.add_function(Box::new(move |t| {
            let at = index(t);
            let f = known.get(at).map_or("?", String::as_str);
            if let Some(rest) = &rest
                && rest(t, at, f)?
            {
                return Ok(());
            }
            t.process().note_missing(format!("{library}: {f}"));
            t.give(0);
            Ok(())
        }))?;
        let mut add = |name: String, index: usize, address: u64| {
            b.functions.push((name, b.code.len() as u64));
            b.code.extend(stub(abi, index as u16, address));
        };
        // The index has 16 bits. No library of the platform has as many functions.
        for (i, f) in names.iter().enumerate().take(1 << 16) {
            add(f.clone(), i, report);
        }
        for (f, code) in functions {
            let address = self.add_function(code)?;
            self.hosted.functions.write().insert((name.clone(), f.clone()), address);
            add(f, 0, address);
        }
        let others = original.variables.into_iter().filter(|v| !pointers.contains_key(&v.name));
        let empty = vec![0; abi.word() as usize];
        let own = pointers.iter().map(|(name, bytes)| Variable {
            name: name.clone(),
            content: empty.clone(),
            target: Some(bytes.clone()),
        });
        for v in others.chain(own) {
            let at = b.data.len() as u64;
            b.data.extend(&v.content);
            b.objects.push((v.name, at, v.content.len() as u64));
            if let Some(target) = v.target {
                b.data.resize(b.data.len().next_multiple_of(8), 0);
                b.pointers.push((at, b.data.len() as u64));
                b.data.extend(target);
                // A text at the very end of the original keeps its zero.
                b.data.push(0);
            }
            b.data.resize(b.data.len().next_multiple_of(16), 0);
        }
        Ok(b.build())
    }

    /// The address of a function of the host in one of its libraries, for `eglGetProcAddress` and the like.
    pub fn host_function(&self, library: &str, name: &str) -> Option<u64> {
        let find = || self.hosted.functions.read().get(&(library.to_owned(), name.to_owned())).copied();
        find().or_else(|| {
            // Nobody has opened the library yet. The question for its size makes it.
            self.os().stat(format!("{}/{library}", self.abi().library_folder())).ok()?;
            find()
        })
    }
}

/// Arguments and results of functions of the host.
impl Thread {
    /// All arguments in their order, for functions whose numbers with and without a point follow each other.
    pub fn arguments(&self) -> Reader {
        Reader::direct(self.abi(), &self.cpu, 0)
    }

    /// Makes a copy of some bytes that guest code can read.
    pub fn lend(&self, bytes: Vec<u8>) -> bareapk_os::Result<Loan> {
        self.process().lend(bytes)
    }

    /// An argument that is an integer or an address. `i` counts these only.
    pub fn argument(&self, i: usize) -> u64 {
        match self.abi().arguments().get(i) {
            Some(r) => self.cpu.x[*r],
            // The rest is on the stack.
            None => Reader::direct(self.abi(), &self.cpu, i).integer().unwrap_or(0),
        }
    }

    /// A `float`. `i` counts floating point arguments only, and the first eight.
    pub fn float_argument(&self, i: usize) -> f32 {
        f32::from_bits(self.cpu.v[i & 7] as u32)
    }

    /// A `double`, counted as in [`float_argument`](Self::float_argument).
    pub fn double_argument(&self, i: usize) -> f64 {
        f64::from_bits(self.cpu.v[i & 7] as u64)
    }

    /// Writes an address in the size that addresses have in the guest.
    pub fn write_address(&self, at: u64, v: u64) -> bareapk_os::Result<()> {
        if self.abi().is_wide() { crate::user::write(at, v) } else { crate::user::write(at, v as u32) }
    }

    /// Reads an address in the size that addresses have in the guest.
    pub fn read_address(&self, at: u64) -> bareapk_os::Result<u64> {
        if self.abi().is_wide() { crate::user::read(at) } else { crate::user::read::<u32>(at).map(u64::from) }
    }

    /// Sets the result of the function.
    pub fn give(&mut self, v: u64) {
        if self.abi().is_wide() {
            self.cpu.x[0] = v;
        } else {
            // A result of 64 bits has two registers. Nobody looks at the second one for a smaller result.
            (self.cpu.x[0], self.cpu.x[1]) = (v & 0xffff_ffff, v >> 32);
        }
    }

    pub fn give_float(&mut self, v: f32) {
        if self.abi().is_wide() {
            self.cpu.v[0] = v.to_bits() as u128;
        } else {
            self.cpu.x[0] = v.to_bits() as u64;
        }
    }
}
