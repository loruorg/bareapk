//! Where media files come from: a descriptor, an object of the app, or an address on the network.

use std::io;
use std::sync::{Arc, Weak};

use bareapk_media::container::Source;
use bareapk_os::abi::{O_CLOEXEC, O_RDONLY};
use bareapk_os::{Fd, Os};
use bareapk_vm::{Env, Global, Ref, Registry, Thrown, Vm};
use parking_lot::Mutex;

use crate::raw::nothing;

/// A part of an open file.
pub(crate) struct File {
    os: Arc<Os>,
    fd: Fd,
    start: u64,
    size: u64,
}

impl File {
    /// `fd` stays with the caller. A length beyond the end of the file means its end.
    pub fn new(os: &Arc<Os>, fd: Fd, start: i64, size: i64) -> io::Result<File> {
        let bad = |e: bareapk_os::Errno| io::Error::other(e.message().to_owned());
        let fd = os.dup_from(fd, 0, true).map_err(bad)?;
        let mut file = File { os: os.clone(), fd, start: start.max(0) as u64, size: 0 };
        let whole = (file.os.fstat(fd).map_err(bad)?.size as u64).saturating_sub(file.start);
        file.size = whole.min(size.max(0) as u64);
        Ok(file)
    }

    /// Opens a whole file by its path, or by an address that starts with `file://`.
    pub fn open(os: &Arc<Os>, name: &str) -> io::Result<File> {
        let bad = |e: bareapk_os::Errno| io::Error::other(e.message().to_owned());
        let fd =
            os.open(name.strip_prefix("file://").unwrap_or(name), O_RDONLY | O_CLOEXEC, 0).map_err(bad)?;
        let file = File::new(os, fd, 0, i64::MAX);
        // The file has a copy.
        let _ = os.close(fd);
        file
    }
}

impl Drop for File {
    fn drop(&mut self) {
        // The copy of the descriptor belongs to nobody else.
        let _ = self.os.close(self.fd);
    }
}

impl Source for File {
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        let rest = self.size.saturating_sub(at);
        let count = (out.len() as u64).min(rest) as usize;
        self.os
            .pread(self.fd, &mut out[..count], (self.start + at) as i64)
            .map_err(|e| io::Error::other(e.message().to_owned()))
    }

    fn size(&self) -> Option<u64> {
        Some(self.size)
    }
}

/// Runs Java code on any thread. Threads of a player are none of the runtime until they need this.
fn with_java<R>(vm: &Weak<Vm>, f: impl FnOnce(&Env) -> Result<R, Thrown>) -> io::Result<R> {
    let vm = vm.upgrade().ok_or_else(|| io::Error::other("the session has ended"))?;
    let run = |env: &Env| {
        f(env).map_err(|thrown| {
            let text = env.describe(env.catch(thrown));
            io::Error::other(text)
        })
    };
    match vm.current() {
        // Whoever reads has left the runtime for that time.
        Some(env) => env.managed(|| run(env)),
        None => run(&*vm.attach_java("media reader", true)?),
    }
}

/// A `MediaDataSource` of the app.
pub(super) struct Callback {
    vm: Weak<Vm>,
    object: Global,
    size: Option<u64>,
}

impl Callback {
    pub fn new(env: &Env, object: Ref) -> Result<Callback, Thrown> {
        let size = env.call::<i64>(object, "getSize", "()J", ())?;
        Ok(Callback {
            vm: Arc::downgrade(env.vm()),
            object: env.global(object),
            size: u64::try_from(size).ok(),
        })
    }
}

impl Source for Callback {
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        with_java(&self.vm, |env| {
            let array = env.new_array::<i8>(out.len())?;
            let args = (at as i64, array, 0, out.len() as i32);
            let count = env.call::<i32>(self.object.get(env), "readAt", "(J[BII)I", args)?;
            let count = usize::try_from(count).unwrap_or(0).min(out.len());
            env.elements::<i8>(array)?.read(0, bytemuck::cast_slice_mut(&mut out[..count]));
            Ok(count)
        })
    }

    fn size(&self) -> Option<u64> {
        self.size
    }
}

impl Drop for Callback {
    fn drop(&mut self) {
        let _ = with_java(&self.vm, |env| env.call::<()>(self.object.get(env), "close", "()V", ()));
    }
}

/// Bytes of a download that are kept, in pieces.
const PIECE: usize = 64 << 10;
const PIECES: usize = 16;

/// A file on a web server, read through the `MediaHTTPConnection` of the platform, which knows cookies and proxies.
pub(super) struct Download {
    vm: Weak<Vm>,
    connection: Global,
    size: Option<u64>,
    /// Number and content of the pieces that were read last.
    pieces: Mutex<Vec<(u64, Arc<Vec<u8>>)>>,
}

impl Download {
    /// `service` is a `MediaHTTPService`, and `headers` has a line for each one.
    pub fn new(env: &Env, service: Ref, address: &str, headers: &str) -> Result<Download, Thrown> {
        let text = "()Landroid/media/IMediaHTTPConnection;";
        let connection = env.call::<Ref>(service, "makeHTTPConnection", text, ())?;
        let (address, headers) = (env.new_string(address)?, env.new_string(headers)?);
        let text = "(Ljava/lang/String;Ljava/lang/String;)Landroid/os/IBinder;";
        env.call::<Ref>(connection, "connect", text, (address, headers))?;
        Ok(Download {
            vm: Arc::downgrade(env.vm()),
            connection: env.global(connection),
            size: None,
            pieces: Mutex::default(),
        })
    }

    /// Asks the server for the start and the length.
    pub fn begin(&mut self) -> io::Result<()> {
        self.piece(0)?;
        let size =
            with_java(&self.vm, |env| env.call::<i64>(self.connection.get(env), "getSize", "()J", ()))?;
        self.size = u64::try_from(size).ok();
        Ok(())
    }

    fn piece(&self, n: u64) -> io::Result<Arc<Vec<u8>>> {
        let mut pieces = self.pieces.lock();
        if let Some(at) = pieces.iter().position(|p| p.0 == n) {
            let found = pieces.remove(at);
            pieces.push(found.clone());
            return Ok(found.1);
        }
        let mut data = vec![0; PIECE];
        let mut done = 0;
        while done < PIECE {
            let at = n * PIECE as u64 + done as u64;
            let count = with_java(&self.vm, |env| {
                let array = env.new_array::<i8>(PIECE - done)?;
                let args = (at as i64, array, (PIECE - done) as i32);
                let count = env.call::<i32>(self.connection.get(env), "readAt", "(J[BI)I", args)?;
                if let Ok(count) = usize::try_from(count) {
                    let count = count.min(PIECE - done);
                    env.elements::<i8>(array)?
                        .read(0, bytemuck::cast_slice_mut(&mut data[done..done + count]));
                }
                Ok(count)
            })?;
            match count {
                0 => break,
                n if n < 0 && self.size.is_some_and(|s| at >= s) => break,
                n if n < 0 => return Err(io::Error::other("the server does not answer")),
                n => done += n as usize,
            }
        }
        data.truncate(done);
        let data = Arc::new(data);
        if pieces.len() == PIECES {
            pieces.remove(0);
        }
        pieces.push((n, data.clone()));
        Ok(data)
    }
}

impl Source for Download {
    fn read_at(&self, at: u64, out: &mut [u8]) -> io::Result<usize> {
        if self.size.is_some_and(|s| at >= s) {
            return Ok(0);
        }
        let piece = self.piece(at / PIECE as u64)?;
        let start = (at % PIECE as u64) as usize;
        let rest = piece.get(start..).unwrap_or_default();
        let count = rest.len().min(out.len());
        out[..count].copy_from_slice(&rest[..count]);
        Ok(count)
    }

    fn size(&self) -> Option<u64> {
        self.size
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        let _ = with_java(&self.vm, |env| env.call::<()>(self.connection.get(env), "disconnect", "()V", ()));
    }
}

/// The headers of a request, from the two arrays that Java code gives.
pub(super) fn headers(env: &Env, keys: Ref, values: Ref) -> Result<String, Thrown> {
    if keys.is_null() || values.is_null() {
        return Ok(String::new());
    }
    let mut out = String::new();
    for (key, value) in env.elements::<Ref>(keys)?.iter().zip(env.elements::<Ref>(values)?.iter()) {
        out += &format!("{}: {}\r\n", env.string(key)?, env.string(value)?);
    }
    Ok(out)
}

pub(super) fn register(reg: &mut Registry) {
    // The Rust side calls the Java methods, so these have nothing to do.
    let methods = [
        ("native_init", "()V"),
        ("native_setup", "()V"),
        ("native_finalize", "()V"),
        ("native_getIMemory", "()Landroid/os/IBinder;"),
        ("native_readAt", "(JI)I"),
    ];
    nothing(reg, "android/media/MediaHTTPConnection", &methods);
}
