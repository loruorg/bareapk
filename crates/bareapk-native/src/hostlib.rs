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

use crate::elf::exports::{self, Exports, Variable};
use crate::elf::{Builder, EM_AARCH64};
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
const FOLDER: &str = "/system/lib64";

/// Functions of the host for one library of the platform.
pub struct HostLibrary {
    name: String,
    functions: BTreeMap<String, HostFunction>,
    pointers: BTreeMap<String, Vec<u8>>,
}

impl HostLibrary {
    /// `name` is that of the file, such as `libEGL.so`.
    pub fn new(name: &str) -> HostLibrary {
        HostLibrary { name: name.to_owned(), functions: BTreeMap::new(), pointers: BTreeMap::new() }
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

    /// Adds a variable that points at these bytes. The original has it empty when the bytes are in another library.
    pub fn pointer(mut self, name: &str, bytes: &[u8]) -> HostLibrary {
        self.pointers.insert(name.to_owned(), bytes.to_owned());
        self
    }
}

/// Addresses of functions of the host by the name of their library.
#[derive(Default)]
pub(crate) struct Hosted(RwLock<HashMap<(String, String), u64>>);

/// Bytes of the code of one function.
const STUB: usize = 24;

/// `movz x17, #index; ldr x16, address; br x16; nop; address`: the function behind the address finds the index in `x17`.
fn stub(index: u16, address: u64) -> [u8; STUB] {
    let mut out = [0; STUB];
    let code = [0xd280_0011 | (index as u32) << 5, 0x5800_0070, 0xd61f_0200, 0xd503_201f];
    for (to, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(code) {
        *to = word.to_le_bytes();
    }
    out[16..].copy_from_slice(&address.to_le_bytes());
    out
}

impl Process {
    /// Puts the libraries of the host into the file system of the guest. Everything that `given` lacks is reported when it is
    /// called. This must happen before the guest loads one of them.
    pub fn add_libraries(&self, given: Vec<HostLibrary>) -> Result<(), NativeError> {
        let mut given: HashMap<String, HostLibrary> =
            given.into_iter().map(|l| (l.name.clone(), l)).collect();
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
            let library = given.remove(name).unwrap_or_else(|| HostLibrary::new(name));
            let original = self.exports(name)?;
            if original.is_none() && library.functions.is_empty() {
                continue;
            }
            self.add_library(library, original.unwrap_or_default())?;
        }
        for library in given.into_values() {
            self.add_library(library, Exports::default())?;
        }
        for (name, mut wanted) in orphans {
            wanted.sort();
            wanted.dedup();
            let original = Exports { functions: wanted, ..Exports::default() };
            self.add_library(HostLibrary::new(&name), original)?;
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
        let library =
            HostLibrary::new("libnetd_client.so").function("netdClientInitDnsOpenProxy", move |t| {
                // The argument is the place for the address of the function.
                let _ = crate::user::write(t.argument(0), open);
                Ok(())
            });
        self.add_library(library, Exports::default())
    }

    /// The names of a library in the image.
    fn exports(&self, name: &str) -> Result<Option<Exports>, NativeError> {
        let path = format!("{FOLDER}/{name}");
        let os = self.os();
        let Ok(fd) = os.open(&path, O_RDONLY | O_CLOEXEC, 0) else { return Ok(None) };
        let len = os.fstat(fd)?.size as usize;
        let mut bytes = vec![0; len];
        let n = os.pread(fd, &mut bytes, 0)?;
        os.close(fd)?;
        let bad = |e: crate::elf::BadElf| NativeError::Platform { path, reason: e.to_string() };
        exports::read(&bytes[..n]).map(Some).map_err(bad)
    }

    fn add_library(&self, library: HostLibrary, original: Exports) -> Result<(), NativeError> {
        let HostLibrary { name, functions, pointers } = library;
        let mut b = Builder::new(EM_AARCH64);
        b.soname = Some(name.clone());
        b.needed = vec!["libc.so".to_owned()];
        let missing: Vec<String> =
            original.functions.into_iter().filter(|f| !functions.contains_key(f)).collect();
        let names = Arc::new(missing);
        let library = name.clone();
        let known = names.clone();
        let report = self.add_function(Box::new(move |t| {
            let f = known.get(t.cpu.x[17] as usize).map_or("?", String::as_str);
            t.process().note_missing(format!("{library}: {f}"));
            t.give(0);
            Ok(())
        }))?;
        let mut add = |name: String, index: usize, address: u64| {
            b.functions.push((name, b.code.len() as u64));
            b.code.extend(stub(index as u16, address));
        };
        // The index has 16 bits. No library of the platform has as many functions.
        for (i, f) in names.iter().enumerate().take(1 << 16) {
            add(f.clone(), i, report);
        }
        for (f, code) in functions {
            let address = self.add_function(code)?;
            self.hosted.0.write().insert((name.clone(), f.clone()), address);
            add(f, 0, address);
        }
        let others = original.variables.into_iter().filter(|v| !pointers.contains_key(&v.name));
        let empty = vec![0; 8];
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
        self.os().add_file(&format!("{FOLDER}/{name}"), b.build(), 0o644)?;
        Ok(())
    }

    /// The address of a function of the host in one of its libraries, for `eglGetProcAddress` and the like.
    pub fn host_function(&self, library: &str, name: &str) -> Option<u64> {
        self.hosted.0.read().get(&(library.to_owned(), name.to_owned())).copied()
    }
}

/// Arguments and results of functions of the host.
impl Thread {
    /// An argument that is an integer or an address. `i` counts these only.
    pub fn argument(&self, i: usize) -> u64 {
        match self.cpu.x[..8].get(i) {
            Some(v) => *v,
            // The rest is on the stack.
            None => crate::user::read(self.cpu.sp + 8 * (i as u64 - 8)).unwrap_or(0),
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

    /// Sets the result of the function.
    pub fn give(&mut self, v: u64) {
        self.cpu.x[0] = v;
    }

    pub fn give_float(&mut self, v: f32) {
        self.cpu.v[0] = v.to_bits() as u128;
    }
}
