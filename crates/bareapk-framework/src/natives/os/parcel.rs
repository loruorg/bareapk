//! `android.os.Parcel`: a buffer of values, together with binders and descriptors.
//!
//! The bytes are laid out as on a device, because apps store parcels and some compute sizes. A binder or a descriptor takes
//! the room of its kernel structure, and the object itself is kept beside the bytes.

use std::any::Any;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};

use bareapk_os::binder::{self, Message};
use bareapk_os::{Fd, Os};
use bareapk_vm::{Elements, Env, Global, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use crate::text::modified_utf8;

const FDS_NOT_ALLOWED: i32 = i32::MIN + 7;
const BAD_VALUE: i32 = -22;
/// Size of `flat_binder_object`.
const OBJECT: usize = 24;
/// Types of kernel structures.
const TYPE_BINDER: u32 = 0x7362_2a85;
const TYPE_FD: u32 = 0x6664_2a85;
/// Behind each binder: how stable its interface is.
const STABILITY_LOCAL: i32 = 0b00_1100;
/// `SYST`, in the header of a call.
const HEADER: i32 = 0x5359_5354;
const NO_WORK_SOURCE: i32 = -1;

/// Something of the program itself that all processes of the app can use, such as the layer of a surface.
pub(crate) type Host = Arc<dyn Any + Send + Sync>;

/// Bytes that are too many for a parcel and stand beside it. A device has shared memory for that.
struct Beside(Vec<u8>);

/// As many bytes of a picture go into the parcel itself.
const MOST_INSIDE: usize = 12 * 1024;

pub(super) enum Object {
    Binder(Arc<Global>),
    /// A descriptor that the parcel owns.
    Fd(Fd),
    /// On a device this is a binder too, which code of the system calls.
    Host(Host),
}

/// Something in a parcel that another process can know by a name.
pub(super) enum Shared {
    Binder(Ref),
    Host(Host),
}

struct State {
    data: Vec<u8>,
    at: usize,
    objects: BTreeMap<usize, Object>,
    allow_fds: bool,
    work_source: i32,
}

impl Default for State {
    fn default() -> Self {
        Self {
            data: Vec::new(),
            at: 0,
            objects: BTreeMap::new(),
            allow_fds: true,
            work_source: NO_WORK_SOURCE,
        }
    }
}

/// The Rust side of a `Parcel`.
pub(crate) struct Parcel {
    os: Arc<Os>,
    state: Mutex<State>,
}

impl State {
    /// Writes bytes at the position and fills up to a multiple of four with zeros.
    fn put(&mut self, bytes: &[u8]) {
        let end = self.at + bytes.len().next_multiple_of(4);
        if self.data.len() < end {
            self.data.resize(end, 0);
        }
        self.data[self.at..self.at + bytes.len()].copy_from_slice(bytes);
        self.data[self.at + bytes.len()..end].fill(0);
        self.at = end;
    }

    fn put_i32(&mut self, value: i32) {
        self.put(&value.to_le_bytes());
    }

    /// Takes bytes from the position. Without enough of them, the position stays.
    fn take(&mut self, len: usize) -> Option<&[u8]> {
        let end = self.at.checked_add(len.checked_next_multiple_of(4)?)?;
        if end > self.data.len() {
            return None;
        }
        let at = std::mem::replace(&mut self.at, end);
        Some(&self.data[at..at + len])
    }

    /// Reading behind the end gives zero, as on a device.
    fn take_word<const N: usize>(&mut self) -> [u8; N] {
        self.take(N).and_then(|b| b.first_chunk().copied()).unwrap_or([0; N])
    }

    fn take_i32(&mut self) -> i32 {
        i32::from_le_bytes(self.take_word())
    }

    /// A length, then as many bytes.
    fn take_bytes(&mut self) -> Option<&[u8]> {
        let len = usize::try_from(self.take_i32()).ok()?;
        self.take(len)
    }

    fn put_object(&mut self, kind: u32, object: Option<Object>) {
        let at = self.at;
        let mut raw = [0; OBJECT];
        raw[..4].copy_from_slice(&kind.to_le_bytes());
        // The address of a binder. An app sees only whether there is one.
        raw[8] = u8::from(object.is_some());
        self.put(&raw);
        if let Some(object) = object {
            self.objects.insert(at, object);
        }
    }

    fn put_text16(&mut self, units: Option<Vec<u16>>) {
        let Some(units) = units else { return self.put_i32(-1) };
        self.put_i32(units.len() as i32);
        let bytes: Vec<u8> = units.iter().chain([&0]).flat_map(|u| u.to_le_bytes()).collect();
        self.put(&bytes);
    }

    fn take_text16(&mut self) -> Option<Vec<u16>> {
        let len = usize::try_from(self.take_i32()).ok().filter(|len| *len < i32::MAX as usize)?;
        let bytes = self.take((len + 1).checked_mul(2)?)?;
        Some(bytes[..len * 2].as_chunks::<2>().0.iter().map(|u| u16::from_le_bytes(*u)).collect())
    }

    /// Frees what lies in a part of the data.
    fn drop_objects(&mut self, os: &Os, from: usize) {
        for (_, object) in self.objects.split_off(&from) {
            if let Object::Fd(fd) = object {
                let _ = os.close(fd);
            }
        }
    }

    fn has_fds(&self, from: usize, to: usize) -> bool {
        // An object counts when all of it is in the range.
        let mut inside = self.objects.range(from..to.max(from));
        inside.any(|(at, o)| matches!(o, Object::Fd(_)) && at + OBJECT <= to)
    }
}

impl Parcel {
    pub fn new(env: &Env) -> Self {
        ALLOCATED.fetch_add(1, Relaxed);
        Self { os: env.vm().os().clone(), state: Mutex::default() }
    }

    /// The content for another process. `name` says what a binder is there. The descriptors still belong to the parcel.
    pub(super) fn to_message(
        &self,
        env: &Env,
        mut name: impl FnMut(Shared) -> Result<binder::Object, Thrown>,
    ) -> Result<Message, Thrown> {
        enum Found {
            Binder(Arc<Global>),
            Fd(Fd),
            Host(Host),
        }
        // No lock may be held while the collector could run.
        let (bytes, found) = {
            let state = self.state.lock();
            let found = state.objects.iter().map(|(at, object)| {
                let object = match object {
                    Object::Binder(binder) => Found::Binder(binder.clone()),
                    Object::Fd(fd) => Found::Fd(*fd),
                    Object::Host(host) => Found::Host(host.clone()),
                };
                (*at, object)
            });
            (state.data.clone(), found.collect::<Vec<_>>())
        };
        let mut objects = Vec::with_capacity(found.len());
        for (at, object) in found {
            let object = match object {
                Found::Binder(binder) => name(Shared::Binder(binder.get(env)))?,
                Found::Host(host) => name(Shared::Host(host))?,
                Found::Fd(fd) => binder::Object::File(fd),
            };
            objects.push((at, object));
        }
        Ok(Message { bytes, objects })
    }

    /// The same for the last use of the parcel: the descriptors belong to the message then.
    pub(super) fn take_message(
        &self,
        env: &Env,
        name: impl FnMut(Shared) -> Result<binder::Object, Thrown>,
    ) -> Result<Message, Thrown> {
        let message = self.to_message(env, name)?;
        let objects = std::mem::take(&mut self.state.lock().objects);
        drop(objects);
        Ok(message)
    }

    /// What another process has sent, to read from its start. `object` gives what a name means here, and nothing for what is
    /// gone. The parcel has the descriptors.
    pub(super) fn from_message(
        env: &Env,
        message: Message,
        object: impl Fn(binder::Object) -> Result<Option<Object>, Thrown>,
    ) -> Result<Self, Thrown> {
        let parcel = Self::new(env);
        // The descriptors first, so that the parcel closes them also when a binder fails.
        let (files, binders): (Vec<_>, Vec<_>) =
            message.objects.into_iter().partition(|(_, object)| matches!(object, binder::Object::File(_)));
        {
            let mut state = parcel.state.lock();
            state.data = message.bytes;
            state.objects.extend(files.into_iter().filter_map(|(at, file)| match file {
                binder::Object::File(fd) => Some((at, Object::Fd(fd))),
                _ => None,
            }));
        }
        for (at, name) in binders {
            if let Some(object) = object(name)? {
                parcel.state.lock().objects.insert(at, object);
            }
        }
        Ok(parcel)
    }

    /// Takes over the content of another one, in the place of its own.
    pub fn replace(&self, by: Self) {
        let new = std::mem::take(&mut *by.state.lock());
        let mut state = self.state.lock();
        state.drop_objects(&self.os, 0);
        let allow_fds = state.allow_fds;
        *state = State { allow_fds, ..new };
    }

    /// How many bytes it has.
    pub fn len(&self) -> usize {
        self.state.lock().data.len()
    }

    pub fn read_text(&self) -> Option<String> {
        self.state.lock().take_text16().map(|units| String::from_utf16_lossy(&units))
    }

    pub fn write_i32(&self, value: i32) {
        self.state.lock().put_i32(value);
    }

    pub fn write_i64(&self, value: i64) {
        self.state.lock().put(&value.to_le_bytes());
    }

    pub fn write_f32(&self, value: f32) {
        self.state.lock().put(&value.to_le_bytes());
    }

    /// A length, then the bytes.
    pub fn write_bytes(&self, bytes: &[u8]) {
        let mut state = self.state.lock();
        state.put_i32(bytes.len() as i32);
        state.put(bytes);
    }

    pub fn read_i32(&self) -> i32 {
        self.state.lock().take_i32()
    }

    pub fn read_i64(&self) -> i64 {
        i64::from_le_bytes(self.state.lock().take_word())
    }

    pub fn read_f32(&self) -> f32 {
        f32::from_le_bytes(self.state.lock().take_word())
    }

    pub fn read_bytes(&self) -> Option<Vec<u8>> {
        self.state.lock().take_bytes().map(<[u8]>::to_vec)
    }

    pub fn write_text(&self, text: &str) {
        self.state.lock().put_text16(Some(text.encode_utf16().collect()));
    }

    /// The whole content from the start on, without the position.
    pub fn words(&self) -> Vec<i32> {
        self.state.lock().data.as_chunks::<4>().0.iter().map(|w| i32::from_le_bytes(*w)).collect()
    }

    pub fn write_binder(&self, env: &Env, binder: Ref) {
        // The handle is made first, because no lock may be held while the collector could run.
        let object = binder.non_null().map(|b| Object::Binder(Arc::new(env.global(b))));
        let mut state = self.state.lock();
        state.put_object(TYPE_BINDER, object);
        state.put_i32(STABILITY_LOCAL);
    }

    pub fn read_binder(&self, env: &Env) -> Ref {
        let mut state = self.state.lock();
        let at = state.at;
        if state.take(OBJECT).is_none() {
            return Ref::NULL;
        }
        state.take_i32();
        match state.objects.get(&at) {
            Some(Object::Binder(binder)) => binder.get(env),
            _ => Ref::NULL,
        }
    }

    /// Writes something of the program itself. It takes the room of a binder, which it is on a device.
    pub fn write_host(&self, host: Host) {
        let mut state = self.state.lock();
        state.put_object(TYPE_BINDER, Some(Object::Host(host)));
        state.put_i32(STABILITY_LOCAL);
    }

    /// The opposite, for a value of this type.
    pub fn read_host<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        let mut state = self.state.lock();
        let at = state.at;
        state.take(OBJECT)?;
        state.take_i32();
        match state.objects.get(&at) {
            Some(Object::Host(host)) => host.clone().downcast().ok(),
            _ => None,
        }
    }

    /// Writes the bytes of a picture. Many of them stand beside the parcel, unless nothing but the parcel itself may go over.
    pub fn write_picture(&self, bytes: &[u8]) {
        let is_beside = bytes.len() > MOST_INSIDE && self.state.lock().allow_fds;
        self.write_i32(is_beside.into());
        if is_beside {
            self.write_host(Arc::new(Beside(bytes.to_vec())));
        } else {
            self.write_bytes(bytes);
        }
    }

    /// Gives what [`write_picture`](Self::write_picture) has written to `read`.
    pub fn read_picture<R>(&self, read: impl FnOnce(&[u8]) -> R) -> Option<R> {
        if self.read_i32() == 0 {
            return self.read_bytes().map(|bytes| read(&bytes));
        }
        self.read_host::<Beside>().map(|beside| read(&beside.0))
    }

    /// Stores a copy of a descriptor.
    fn write_fd(&self, fd: Fd) -> Result<(), i32> {
        if !self.state.lock().allow_fds {
            return Err(FDS_NOT_ALLOWED);
        }
        let copy = self.os.dup_from(fd, 0, true).map_err(|e| -e.raw())?;
        self.state.lock().put_object(TYPE_FD, Some(Object::Fd(copy)));
        Ok(())
    }

    /// A new copy of the descriptor at the position.
    fn read_fd(&self) -> Option<Fd> {
        let mut state = self.state.lock();
        let at = state.at;
        state.take(OBJECT)?;
        match state.objects.get(&at) {
            Some(Object::Fd(fd)) => self.os.dup_from(*fd, 0, true).ok(),
            _ => None,
        }
    }

    fn clear(&self) {
        let mut state = self.state.lock();
        state.drop_objects(&self.os, 0);
        *state = State::default();
    }

    fn append(&self, other: &Self, offset: usize, len: usize) -> Result<bool, i32> {
        if len == 0 {
            return Ok(false);
        }
        // Copied out first: a parcel can be appended to itself, and only one lock is held at a time.
        let (bytes, objects) = {
            let from = other.state.lock();
            let end = offset.checked_add(len).filter(|end| *end <= from.data.len()).ok_or(BAD_VALUE)?;
            let mut objects = Vec::new();
            for (at, object) in from.objects.range(offset..end).filter(|(at, _)| *at + OBJECT <= end) {
                objects.push((
                    at - offset,
                    match object {
                        Object::Binder(binder) => Object::Binder(binder.clone()),
                        Object::Host(host) => Object::Host(host.clone()),
                        Object::Fd(fd) => Object::Fd(self.os.dup_from(*fd, 0, true).map_err(|e| -e.raw())?),
                    },
                ));
            }
            (from.data[offset..end].to_vec(), objects)
        };
        let has_fds = objects.iter().any(|(_, o)| matches!(o, Object::Fd(_)));
        let mut state = self.state.lock();
        let at = state.at;
        state.put(&bytes);
        state.objects.extend(objects.into_iter().map(|(offset, o)| (at + offset, o)));
        if has_fds && !state.allow_fds { Err(FDS_NOT_ALLOWED) } else { Ok(has_fds) }
    }
}

impl Drop for Parcel {
    fn drop(&mut self) {
        ALLOCATED.fetch_sub(1, Relaxed);
        self.state.get_mut().drop_objects(&self.os, 0);
    }
}

impl Parcel {
    /// All that was written. Binders and files are only numbers there.
    pub(super) fn bytes(&self) -> Vec<u8> {
        self.state.lock().data.clone()
    }
}

/// How many parcels live, for `Parcel.getGlobalAllocCount`.
static ALLOCATED: AtomicI64 = AtomicI64::new(0);

/// The parcel behind a `Parcel` object.
pub(crate) fn of_object(env: &Env, parcel: Ref) -> Result<Peer<Parcel>, Thrown> {
    let raw = env.field::<i64>(parcel, "mNativePtr")?;
    Peer::from_raw(env, raw).ok_or_else(|| env.throw_state("the parcel was recycled"))
}

fn throw_error(env: &Env, error: i32) -> Thrown {
    match error {
        FDS_NOT_ALLOWED => {
            env.throw("java/lang/RuntimeException", "Not allowed to write file descriptors here")
        }
        BAD_VALUE => env.throw("java/lang/RuntimeException", "Bad file descriptor or range in a parcel"),
        other => env.throw("java/lang/RuntimeException", &format!("Unknown binder error code. {other:#x}")),
    }
}

fn units(env: &Env, text: Ref) -> Option<Vec<u16>> {
    text.non_null().map(|t| env.text(t).units().collect())
}

/// Bytes of a Java array. The caller has checked the range.
fn bytes_of(env: &Env, array: Ref, offset: i32, len: i32) -> Result<Vec<u8>, Thrown> {
    let elements: Elements<'_, i8> = env.array_range(array, offset, len)?;
    let mut out = vec![0i8; elements.len()];
    elements.read(0, &mut out);
    Ok(out.into_iter().map(|b| b as u8).collect())
}

fn new_bytes(env: &Env, bytes: &[u8]) -> Result<Ref, Thrown> {
    let signed: Vec<i8> = bytes.iter().map(|b| *b as i8).collect();
    env.new_array_from(&signed)
}

fn write_byte_array(env: &Env, p: Peer<Parcel>, array: Ref, offset: i32, len: i32) -> Result<(), Thrown> {
    if array.is_null() {
        p.write_i32(-1);
        return Ok(());
    }
    p.write_bytes(&bytes_of(env, array, offset, len)?);
    Ok(())
}

/// A blob has its length, the number of the way it is sent, and its bytes. It is always sent in the parcel itself.
fn write_blob(env: &Env, p: Peer<Parcel>, array: Ref, offset: i32, len: i32) -> Result<(), Thrown> {
    if array.is_null() {
        p.write_i32(-1);
        return Ok(());
    }
    let bytes = bytes_of(env, array, offset, len)?;
    let mut state = p.state.lock();
    state.put_i32(bytes.len() as i32);
    state.put_i32(0);
    state.put(&bytes);
    Ok(())
}

fn read_blob(env: &Env, p: Peer<Parcel>) -> Result<Ref, Thrown> {
    let bytes = {
        let mut state = p.state.lock();
        let len = usize::try_from(state.take_i32());
        len.ok().and_then(|len| {
            state.take_i32();
            state.take(len).map(<[u8]>::to_vec)
        })
    };
    bytes.map_or(Ok(Ref::NULL), |b| new_bytes(env, &b))
}

fn create_byte_array(env: &Env, p: Peer<Parcel>) -> Result<Ref, Thrown> {
    let bytes = p.read_bytes();
    bytes.map_or(Ok(Ref::NULL), |b| new_bytes(env, &b))
}

fn read_byte_array(env: &Env, p: Peer<Parcel>, array: Ref, len: i32) -> Result<bool, Thrown> {
    let Some(bytes) = p.read_bytes().filter(|b| b.len() == len.max(0) as usize && !array.is_null()) else {
        return Ok(false);
    };
    let signed: Vec<i8> = bytes.iter().map(|b| *b as i8).collect();
    env.elements::<i8>(array)?.write(0, &signed);
    Ok(true)
}

fn write_string8(env: &Env, p: Peer<Parcel>, text: Ref) {
    let Some(text) = text.non_null() else { return p.write_i32(-1) };
    let mut bytes = modified_utf8(env.text(text).units());
    let len = bytes.len() as i32;
    bytes.push(0);
    let mut state = p.state.lock();
    state.put_i32(len);
    state.put(&bytes);
}

fn read_string8(env: &Env, p: Peer<Parcel>) -> Result<Ref, Thrown> {
    let bytes = {
        let mut state = p.state.lock();
        let len = usize::try_from(state.take_i32()).ok().filter(|len| *len < i32::MAX as usize);
        len.and_then(|len| state.take(len + 1).map(|b| b[..len].to_vec()))
    };
    bytes.map_or(Ok(Ref::NULL), |b| env.new_string_mutf8(&b))
}

fn read_string16(env: &Env, p: Peer<Parcel>) -> Result<Ref, Thrown> {
    let units = p.state.lock().take_text16();
    units.map_or(Ok(Ref::NULL), |u| env.new_string_utf16(&u))
}

fn write_descriptor(env: &Env, p: Peer<Parcel>, descriptor: Ref) -> Result<(), Thrown> {
    let fd = env.field::<i32>(descriptor, "descriptor")?;
    p.write_fd(fd).map_err(|error| throw_error(env, error))
}

fn read_descriptor(env: &Env, p: Peer<Parcel>) -> Result<Ref, Thrown> {
    match p.read_fd() {
        Some(fd) => new_descriptor(env, fd),
        None => Ok(Ref::NULL),
    }
}

/// A `java.io.FileDescriptor` for a descriptor.
pub(crate) fn new_descriptor(env: &Env, fd: Fd) -> Result<Ref, Thrown> {
    let object = env.new_object("java/io/FileDescriptor", "()V", ())?;
    env.set_field(object, "descriptor", fd)?;
    Ok(object)
}

fn marshall(env: &Env, p: Peer<Parcel>) -> Result<Ref, Thrown> {
    let bytes = {
        let state = p.state.lock();
        state.objects.is_empty().then(|| state.data.clone())
    };
    match bytes {
        Some(bytes) => new_bytes(env, &bytes),
        None => Err(env.throw(
            "java/lang/RuntimeException",
            "Tried to marshall a Parcel that contained objects (binders or FDs).",
        )),
    }
}

fn unmarshall(env: &Env, p: Peer<Parcel>, array: Ref, offset: i32, len: i32) -> Result<(), Thrown> {
    let bytes = bytes_of(env, array, offset, len)?;
    let mut state = p.state.lock();
    state.drop_objects(&p.os, 0);
    (state.data, state.at) = (bytes, 0);
    Ok(())
}

fn append_from(env: &Env, p: Peer<Parcel>, other: Peer<Parcel>, offset: i32, len: i32) -> Result<(), Thrown> {
    let range = usize::try_from(offset).and_then(|o| Ok((o, usize::try_from(len)?)));
    let (offset, len) = range.map_err(|_| throw_error(env, BAD_VALUE))?;
    p.append(&other, offset, len).map(|_| ()).map_err(|error| throw_error(env, error))
}

fn compare_in_range(
    env: &Env,
    a: Peer<Parcel>,
    at: i32,
    b: Peer<Parcel>,
    other: i32,
    len: i32,
) -> Result<bool, Thrown> {
    let part = |p: &Parcel, at: i32| {
        let state = p.state.lock();
        let at = usize::try_from(at).ok()?;
        state.data.get(at..at.checked_add(usize::try_from(len).ok()?)?).map(<[u8]>::to_vec)
    };
    match (part(&a, at), part(&b, other)) {
        (Some(a), Some(b)) => Ok(a == b),
        _ => Err(env.throw_argument("invalid range in a parcel")),
    }
}

fn compare(_: &Env, a: Peer<Parcel>, b: Peer<Parcel>) -> i32 {
    let first = a.state.lock().data.clone();
    first.cmp(&b.state.lock().data) as i32
}

fn has_fds_in_range(env: &Env, p: Peer<Parcel>, offset: i32, len: i32) -> Result<bool, Thrown> {
    let state = p.state.lock();
    let range = usize::try_from(offset).ok().zip(usize::try_from(len).ok());
    match range.filter(|(at, len)| at.checked_add(*len).is_some_and(|end| end <= state.data.len())) {
        Some((at, len)) => Ok(state.has_fds(at, at + len)),
        None => {
            drop(state);
            Err(env.throw_argument("range outside of the parcel"))
        }
    }
}

fn write_token(env: &Env, p: Peer<Parcel>, name: Ref) {
    let name = units(env, name);
    let mut state = p.state.lock();
    state.put_i32(0);
    let source = state.work_source;
    state.put_i32(source);
    state.put_i32(HEADER);
    state.put_text16(name);
}

fn enforce_token(env: &Env, p: Peer<Parcel>, name: Ref) -> Result<(), Thrown> {
    let wanted = units(env, name);
    let found = {
        let mut state = p.state.lock();
        state.take_i32();
        state.take_i32();
        (state.take_i32() == HEADER).then(|| state.take_text16()).flatten()
    };
    if found == wanted {
        return Ok(());
    }
    Err(env.throw("java/lang/SecurityException", "Binder invocation to an incorrect interface"))
}

fn set_size(_: &Env, p: Peer<Parcel>, size: i32) {
    let size = size.max(0) as usize;
    let mut state = p.state.lock();
    state.drop_objects(&p.os, size);
    state.data.resize(size, 0);
    state.at = state.at.min(size);
}

pub(super) fn register(reg: &mut Registry) {
    let number = |n: usize| i32::try_from(n).unwrap_or(i32::MAX);
    reg.class("android/os/Parcel")
        .method("nativeCreate", "()J", |env: &Env| Peer::new(env, Parcel::new(env)))
        .method("nativeDestroy", "(J)V", |_: &Env, p: Peer<Parcel>| p.free())
        .method("nativeFreeBuffer", "(J)V", |_: &Env, p: Peer<Parcel>| p.clear())
        .method("nativeMarkSensitive", "(J)V", |_: &Env, _: Peer<Parcel>| {})
        .method("nativeMarkForBinder", "(JLandroid/os/IBinder;)V", |_: &Env, _: Peer<Parcel>, _: Ref| {})
        .method("nativeIsForRpc", "(J)Z", |_: &Env, _: Peer<Parcel>| false)
        .method("nativeDataSize", "(J)I", move |_: &Env, p: Peer<Parcel>| number(p.state.lock().data.len()))
        .method("nativeDataAvail", "(J)I", move |_: &Env, p: Peer<Parcel>| {
            let state = p.state.lock();
            number(state.data.len().saturating_sub(state.at))
        })
        .method("nativeDataPosition", "(J)I", move |_: &Env, p: Peer<Parcel>| number(p.state.lock().at))
        .method("nativeDataCapacity", "(J)I", move |_: &Env, p: Peer<Parcel>| {
            number(p.state.lock().data.capacity())
        })
        .method("nativeSetDataSize", "(JI)V", set_size)
        .method("nativeSetDataPosition", "(JI)V", |_: &Env, p: Peer<Parcel>, at: i32| {
            p.state.lock().at = at.max(0) as usize;
        })
        .method("nativeSetDataCapacity", "(JI)V", |_: &Env, p: Peer<Parcel>, size: i32| {
            let mut state = p.state.lock();
            let more = (size.max(0) as usize).saturating_sub(state.data.len());
            state.data.reserve_exact(more);
        })
        .method("nativePushAllowFds", "(JZ)Z", |_: &Env, p: Peer<Parcel>, allow: bool| {
            let mut state = p.state.lock();
            let before = state.allow_fds;
            state.allow_fds &= allow;
            before
        })
        .method("nativeRestoreAllowFds", "(JZ)V", |_: &Env, p: Peer<Parcel>, before: bool| {
            p.state.lock().allow_fds = before;
        })
        .method("nativeWriteInt", "(JI)I", |_: &Env, p: Peer<Parcel>, value: i32| {
            p.write_i32(value);
            0
        })
        .method("nativeWriteLong", "(JJ)I", |_: &Env, p: Peer<Parcel>, value: i64| {
            p.write_i64(value);
            0
        })
        .method("nativeWriteFloat", "(JF)I", |_: &Env, p: Peer<Parcel>, value: f32| {
            p.write_f32(value);
            0
        })
        .method("nativeWriteDouble", "(JD)I", |_: &Env, p: Peer<Parcel>, value: f64| {
            p.write_i64(value.to_bits() as i64);
            0
        })
        .method("nativeReadInt", "(J)I", |_: &Env, p: Peer<Parcel>| p.read_i32())
        .method("nativeReadLong", "(J)J", |_: &Env, p: Peer<Parcel>| p.read_i64())
        .method("nativeReadFloat", "(J)F", |_: &Env, p: Peer<Parcel>| p.read_f32())
        .method("nativeReadDouble", "(J)D", |_: &Env, p: Peer<Parcel>| f64::from_bits(p.read_i64() as u64))
        .method("nativeWriteByteArray", "(J[BII)V", write_byte_array)
        .method("nativeWriteBlob", "(J[BII)V", write_blob)
        .method("nativeReadBlob", "(J)[B", read_blob)
        .method("nativeCreateByteArray", "(J)[B", create_byte_array)
        .method("nativeReadByteArray", "(J[BI)Z", read_byte_array)
        .method("nativeWriteString8", "(JLjava/lang/String;)V", write_string8)
        .method("nativeReadString8", "(J)Ljava/lang/String;", read_string8)
        .method("nativeWriteString16", "(JLjava/lang/String;)V", |env: &Env, p: Peer<Parcel>, text: Ref| {
            let units = units(env, text);
            p.state.lock().put_text16(units);
        })
        .method("nativeReadString16", "(J)Ljava/lang/String;", read_string16)
        .method(
            "nativeWriteStrongBinder",
            "(JLandroid/os/IBinder;)V",
            |env: &Env, p: Peer<Parcel>, b: Ref| {
                p.write_binder(env, b);
            },
        )
        .method("nativeReadStrongBinder", "(J)Landroid/os/IBinder;", |env: &Env, p: Peer<Parcel>| {
            p.read_binder(env)
        })
        .method("nativeWriteFileDescriptor", "(JLjava/io/FileDescriptor;)V", write_descriptor)
        .method("nativeReadFileDescriptor", "(J)Ljava/io/FileDescriptor;", read_descriptor)
        .method("nativeMarshall", "(J)[B", marshall)
        .method("nativeUnmarshall", "(J[BII)V", unmarshall)
        .method("nativeAppendFrom", "(JJII)V", append_from)
        .method("nativeCompareData", "(JJ)I", compare)
        .method("nativeCompareDataInRange", "(JIJII)Z", compare_in_range)
        .method("nativeHasFileDescriptors", "(J)Z", |_: &Env, p: Peer<Parcel>| {
            p.state.lock().has_fds(0, usize::MAX)
        })
        .method("nativeHasFileDescriptorsInRange", "(JII)Z", has_fds_in_range)
        .method("nativeWriteInterfaceToken", "(JLjava/lang/String;)V", write_token)
        .method("nativeEnforceInterface", "(JLjava/lang/String;)V", enforce_token)
        .method("nativeReplaceCallingWorkSourceUid", "(JI)Z", |_: &Env, p: Peer<Parcel>, uid: i32| {
            p.state.lock().work_source = uid;
            true
        })
        .method("nativeReadCallingWorkSourceUid", "(J)I", |_: &Env, p: Peer<Parcel>| {
            p.state.lock().work_source
        })
        .method("nativeSignalExceptionForError", "(I)V", |env: &Env, error: i32| -> Result<(), Thrown> {
            Err(throw_error(env, error))
        })
        .method("nativeGetOpenAshmemSize", "(J)J", |_: &Env, _: Peer<Parcel>| 0i64)
        .method("getGlobalAllocSize", "()J", |_: &Env| 0i64)
        .method("getGlobalAllocCount", "()J", |_: &Env| ALLOCATED.load(Relaxed));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_laid_out_as_on_a_device() {
        let mut state = State::default();
        state.put_i32(5);
        state.put(&[1, 2, 3]);
        state.put_text16(Some("ab".encode_utf16().collect()));
        state.put_text16(None);
        assert_eq!(state.data.len(), 4 + 4 + 4 + 8 + 4);
        assert_eq!(&state.data[4..8], [1, 2, 3, 0]);
        state.at = 0;
        assert_eq!(state.take_i32(), 5);
        assert_eq!(state.take(3).unwrap(), [1, 2, 3]);
        assert_eq!(state.take_text16().unwrap(), [97, 98]);
        assert_eq!(state.take_text16(), None);
        assert_eq!(state.take_i32(), 0);
    }

    #[test]
    fn a_length_that_is_too_large_gives_nothing() {
        let mut state = State::default();
        state.put_i32(i32::MAX);
        state.at = 0;
        assert_eq!(state.take_text16(), None);
        state.at = 0;
        assert_eq!(state.take_bytes(), None);
    }

    #[test]
    fn descriptors_in_a_range() {
        let mut state = State::default();
        state.put_i32(1);
        state.put_object(TYPE_FD, Some(Object::Fd(100)));
        assert!(
            state.has_fds(0, 28) && !state.has_fds(8, 9) && !state.has_fds(0, 4) && !state.has_fds(28, 40)
        );
        state.objects.clear();
    }
}
