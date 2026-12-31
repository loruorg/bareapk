//! `java.util.zip.ZipFile`.

use std::sync::Arc;

use bareapk_os::{Fd, Os, abi::*};

use super::zip::{Directory, Entry, ZipError};
use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

/// An opened archive. Its bytes are mapped, because an APK can have hundreds of megabytes.
pub(super) struct Zip {
    os: Arc<Os>,
    fd: Fd,
    at: usize,
    len: usize,
    directory: Directory,
}

impl Zip {
    pub fn open(os: &Arc<Os>, path: &str) -> Result<Zip, Result<bareapk_os::Errno, ZipError>> {
        let fd = os.open(path, O_RDONLY | O_CLOEXEC, 0).map_err(Ok)?;
        let mut zip = Zip { os: os.clone(), fd, at: 0, len: 0, directory: Directory::default() };
        zip.len = os.fstat(fd).map_err(Ok)?.size as usize;
        if zip.len > 0 {
            // SAFETY: the system chooses the address, so nothing is replaced.
            zip.at = unsafe { os.mmap(0, zip.len, PROT_READ, MAP_PRIVATE, fd, 0) }.map_err(Ok)?;
        }
        // A library of the platform is its bare DEX file. It has no entries that somebody could ask for.
        if !zip.data().starts_with(b"dex\n") {
            zip.directory = Directory::read(zip.data()).map_err(Err)?;
        }
        Ok(zip)
    }

    pub fn has(&self, name: &str) -> bool {
        self.directory.find(self.data(), name.as_bytes()).is_some()
    }

    fn data(&self) -> &[u8] {
        if self.at == 0 {
            return &[];
        }
        // SAFETY: the mapping has `len` bytes and lives as long as `self`.
        unsafe { std::slice::from_raw_parts(self.at as *const u8, self.len) }
    }
}

impl Drop for Zip {
    fn drop(&mut self) {
        if self.at != 0 {
            // SAFETY: nobody can use the mapping any more. An error would mean that it is gone already.
            let _ = unsafe { self.os.munmap(self.at, self.len) };
        }
        let _ = self.os.close(self.fd);
    }
}

/// An entry that Java code holds.
struct Held {
    zip: Arc<Zip>,
    index: usize,
}

impl Held {
    fn entry(&self) -> Entry<'_> {
        // The number was in the list when this was made, and the list does not change.
        self.zip.directory.entry(self.zip.data(), self.index).unwrap_or_default()
    }
}

type Open = Peer<Arc<Zip>>;

fn array(env: &Env, data: &[u8]) -> Result<Ref, Thrown> {
    if data.is_empty() { Ok(Ref::NULL) } else { env.new_array_from(bytemuck::cast_slice::<u8, i8>(data)) }
}

pub(super) fn register(reg: &mut Registry) {
    let mut c = reg.class("java/util/zip/ZipFile");
    c.method(
        "open",
        "(Ljava/lang/String;IJZ)J",
        |env: &Env, _: Ref, path: String, _: i32, _: i64, _: bool| {
            let opened = env.blocking(|| Zip::open(env.vm().os(), &path));
            match opened {
                Ok(zip) => Ok(Peer::new(env, Arc::new(zip))),
                Err(Ok(e)) if e == bareapk_os::Errno::ENOENT => Err(env
                    .throw("java/io/FileNotFoundException", &format!("{path} (No such file or directory)"))),
                Err(Ok(e)) => Err(env.throw("java/util/zip/ZipException", e.message())),
                Err(Err(e)) => Err(env.throw("java/util/zip/ZipException", &e.to_string())),
            }
        },
    )
    .method("close", "(J)V", |_: &Env, zip: Open| zip.free())
    .method("getTotal", "(J)I", |_: &Env, zip: Open| zip.directory.len() as i32)
    // Files that start with an archive have the first entry at their start.
    .method("startsWithLOC", "(J)Z", |_: &Env, zip: Open| zip.data().starts_with(b"PK\x03\x04"))
    .method("getCommentBytes", "(J)[B", |env: &Env, zip: Open| array(env, zip.directory.comment(zip.data())))
    .method("getFileDescriptor", "(J)I", |_: &Env, zip: Open| zip.fd)
    .method("getZipMessage", "(J)Ljava/lang/String;", |_: &Env, _: i64| Ref::NULL)
    .method("getEntry", "(J[BZ)J", |env: &Env, zip: Open, name: Ref, add_slash: bool| {
        let mut name: Vec<u8> = env.read_array::<i8>(name)?.into_iter().map(|b| b as u8).collect();
        let mut found = zip.directory.find(zip.data(), &name);
        if found.is_none() && add_slash && name.last() != Some(&b'/') {
            name.push(b'/');
            found = zip.directory.find(zip.data(), &name);
        }
        Ok::<_, Thrown>(found.map_or(0, |index| Peer::new(env, Held { zip: (*zip).clone(), index }).raw()))
    })
    .method("getNextEntry", "(JI)J", |env: &Env, zip: Open, index: i32| {
        let index = index as usize;
        if index >= zip.directory.len() {
            return 0;
        }
        Peer::new(env, Held { zip: (*zip).clone(), index }).raw()
    })
    .method("freeEntry", "(JJ)V", |env: &Env, _: i64, entry: i64| {
        env.free_peer(entry);
    })
    .method("getEntryTime", "(J)J", |_: &Env, e: Peer<Held>| i64::from(e.entry().time))
    .method("getEntryCrc", "(J)J", |_: &Env, e: Peer<Held>| i64::from(e.entry().crc))
    .method("getEntrySize", "(J)J", |_: &Env, e: Peer<Held>| e.entry().size as i64)
    .method("getEntryCSize", "(J)J", |_: &Env, e: Peer<Held>| e.entry().compressed as i64)
    .method("getEntryMethod", "(J)I", |_: &Env, e: Peer<Held>| i32::from(e.entry().method))
    .method("getEntryFlag", "(J)I", |_: &Env, e: Peer<Held>| i32::from(e.entry().flags))
    .method("getEntryBytes", "(JI)[B", |env: &Env, e: Peer<Held>, what: i32| {
        let e = e.entry();
        array(env, [e.name, e.extra, e.comment].get(what as usize).copied().unwrap_or_default())
    })
    .method(
        "read",
        "(JJJ[BII)I",
        |env: &Env, zip: Open, e: Peer<Held>, at: i64, to: Ref, start: i32, n: i32| {
            let stored = e.entry().stored(zip.data());
            let stored =
                stored.map_err(|e| env.throw("java/util/zip/ZipException", &format!("ZipFile {e}")))?;
            let rest = usize::try_from(at).ok().and_then(|at| stored.get(at..)).unwrap_or(&[]);
            let n = rest.len().min(n.max(0) as usize);
            if n == 0 {
                return Ok(if at as usize >= stored.len() { -1 } else { 0 });
            }
            env.array_range::<i8>(to, start, n as i32)?.write(0, bytemuck::cast_slice(&rest[..n]));
            Ok(n as i32)
        },
    );
    reg.class("java/util/jar/JarFile").method(
        "getMetaInfEntryNames",
        "()[Ljava/lang/String;",
        |env: &Env, this: Ref| {
            let raw: i64 = env.field(this, "jzfile")?;
            let Some(zip) = Open::from_raw(env, raw) else { return Ok(Ref::NULL) };
            let is_meta =
                |e: &Entry<'_>| e.name.get(..9).is_some_and(|n| n.eq_ignore_ascii_case(b"META-INF/"));
            let meta = zip.directory.entries(zip.data()).filter(is_meta);
            let names: Vec<String> = meta.map(|e| String::from_utf8_lossy(e.name).into_owned()).collect();
            if names.is_empty() { Ok(Ref::NULL) } else { env.new_string_array(&names) }
        },
    );
}
