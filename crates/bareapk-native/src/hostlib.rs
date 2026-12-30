//! Libraries of the platform whose functions are in this program.
//!
//! Apps link with `libandroid.so`, `libEGL.so` and others. On a phone, dozens of other libraries stand behind them. Here the
//! guest gets a small library in the place of each, which has every name of the original. A function either leads to the host,
//! or is reported as missing when somebody calls it, and returns zero.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use bareapk_os::SockAddr;
use bareapk_os::abi::{AF_UNIX, O_CLOEXEC, O_RDONLY, SOCK_CLOEXEC, SOCK_STREAM};
use parking_lot::RwLock;

use crate::abi::{Abi, Reader};
use crate::elf::Builder;
use crate::elf::exports::{self, Exports};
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
/// Libraries of the platform that can run as they are, if everything that they want is there.
const KEPT: [&str; 5] = ["libicuuc.so", "libicui18n.so", "libicu.so", "libandroidicu.so", "liblog.so"];

/// Code for all names of a library that have none of their own. It gets the place of the name among them, and the name.
/// The result is false when it does not know the name either.
type Rest = Box<dyn Fn(&mut Thread, usize, &str) -> Result<bool, Exit> + Send + Sync>;

/// Functions of the host for one library of the platform.
pub struct HostLibrary {
    name: String,
    parts: Parts,
}

#[derive(Default)]
struct Parts {
    functions: BTreeMap<String, HostFunction>,
    rest: Option<Rest>,
}

impl HostLibrary {
    /// `name` is that of the file, such as `libEGL.so`.
    pub fn new(name: &str) -> HostLibrary {
        HostLibrary { name: name.to_owned(), parts: Parts::default() }
    }

    /// Adds a function. It takes its arguments from the thread, with [`Thread::argument`] and [`Thread::float_argument`], and
    /// gives its result to [`Thread::give`].
    pub fn function(
        mut self,
        name: &str,
        f: impl Fn(&mut Thread) -> Result<(), Exit> + Send + Sync + 'static,
    ) -> HostLibrary {
        self.parts.functions.insert(name.to_owned(), Box::new(f));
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
        self.parts.rest = Some(Box::new(f));
        self
    }
}

/// Addresses of functions of the host by the name of their library.
#[derive(Default)]
pub(crate) struct Hosted(RwLock<HashMap<(String, String), u64>>);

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
    /// called. This must happen before the guest loads one of them.
    pub fn add_libraries(&self, given: Vec<HostLibrary>) -> Result<(), NativeError> {
        let mut given: HashMap<String, Parts> = given.into_iter().map(|l| (l.name, l.parts)).collect();
        // Names that a library which stays wants from one that does not exist here.
        let mut orphans: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for name in KEPT {
            let Some(e) = self.exports(name)? else { continue };
            let mut wanted = e.wanted;
            let mut absent = vec![];
            for n in e.needed {
                match self.exports(&n)? {
                    Some(there) => {
                        let known: HashSet<String> = there.functions.into_iter().collect();
                        wanted
                            .retain(|w| !known.contains(w) && !there.variables.iter().any(|v| v.name == *w));
                    }
                    None => absent.push(n),
                }
            }
            for n in absent {
                orphans.entry(n).or_default().extend(wanted.iter().cloned());
            }
        }
        for name in HOSTED {
            let parts = given.remove(name).unwrap_or_default();
            let original = self.exports(name)?;
            if original.is_none() && parts.functions.is_empty() {
                continue;
            }
            self.add_library(name, parts, original.unwrap_or_default())?;
        }
        for (name, parts) in given {
            self.add_library(&name, parts, Exports::default())?;
        }
        for (name, mut wanted) in orphans {
            wanted.sort();
            wanted.dedup();
            self.add_library(&name, Parts::default(), Exports { functions: wanted, ..Exports::default() })?;
        }
        Ok(())
    }

    /// The library through which the C library finds the service for name lookups. Without it, `getaddrinfo` would send its own
    /// questions to a name server.
    pub(crate) fn add_name_service(&self) -> Result<(), NativeError> {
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
        let start: HostFunction = Box::new(move |t| {
            // The argument is the place for the address of the function.
            let _ = t.write_address(t.argument(0), open);
            Ok(())
        });
        let functions = BTreeMap::from([("netdClientInitDnsOpenProxy".to_owned(), start)]);
        self.add_library("libnetd_client.so", Parts { functions, rest: None }, Exports::default())
    }

    /// The names of a library in the image. The libraries for 32-bit Arm are old, so names that came later are taken from those
    /// of the platform for another type.
    fn exports(&self, name: &str) -> Result<Option<Exports>, NativeError> {
        let folder = self.abi().library_folder();
        let own = self.exports_in(folder, name)?;
        if self.abi().is_wide() {
            return Ok(own);
        }
        let Some(newer) = self.exports_in("/system/lib64", name)? else { return Ok(own) };
        let mut all = own.unwrap_or_default();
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
        Ok(Some(all))
    }

    fn exports_in(&self, folder: &str, name: &str) -> Result<Option<Exports>, NativeError> {
        let path = format!("{folder}/{name}");
        let os = self.os();
        let Ok(fd) = os.open(&path, O_RDONLY | O_CLOEXEC, 0) else { return Ok(None) };
        let len = os.fstat(fd)?.size as usize;
        let mut bytes = vec![0; len];
        let n = os.pread(fd, &mut bytes, 0)?;
        os.close(fd)?;
        let bad = |e: crate::elf::BadElf| NativeError::Platform { path, reason: e.to_string() };
        exports::read(&bytes[..n]).map(Some).map_err(bad)
    }

    fn add_library(&self, name: &str, parts: Parts, original: Exports) -> Result<(), NativeError> {
        let Parts { functions, rest } = parts;
        let abi = self.abi();
        let mut b = Builder::new(abi.machine());
        b.soname = Some(name.to_owned());
        b.needed = vec!["libc.so".to_owned()];
        let others: Vec<String> =
            original.functions.into_iter().filter(|f| !functions.contains_key(f)).collect();
        let names = Arc::new(others);
        let library = name.to_owned();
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
            self.hosted.0.write().insert((name.to_owned(), f.clone()), address);
            add(f, 0, address);
        }
        for v in original.variables {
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
        self.os().add_file(&format!("{}/{name}", abi.library_folder()), b.build(), 0o644)?;
        Ok(())
    }

    /// The address of a function of the host in one of its libraries, for `eglGetProcAddress` and the like.
    pub fn host_function(&self, library: &str, name: &str) -> Option<u64> {
        self.hosted.0.read().get(&(library.to_owned(), name.to_owned())).copied()
    }
}

/// Arguments and results of functions of the host.
impl Thread {
    /// All arguments in their order, for functions whose numbers with and without a point follow each other.
    pub fn arguments(&self) -> Reader {
        Reader::direct(self.abi(), &self.cpu, 0)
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
