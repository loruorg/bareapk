//! Calls between the processes of an app, for Java. The transport is [`bareapk_os::binder`], which knows only numbers: this file
//! has the objects behind them.
//!
//! A binder of this process gets the number of its native part. As long as others have it, or a message with it is on its way,
//! it has a hold here, so the collector leaves it alone. A binder of another process is a `BinderProxy`, and there is one for
//! each handle.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use bareapk_os::binder::{
    Binder, Failure, Handle, Incoming, MANAGER, Message, ONE_WAY, Object, Packed, Side,
};
use bareapk_vm::{Env, Global, Peer, Ref, Thrown, Vm, outside};
use parking_lot::Mutex;

use super::binder::{self, Caller};
use super::front;
use super::parcel::{self, Host, Parcel, Shared};
use crate::session::session;
use crate::{processes, services};

/// Calls that each binder answers without its Java code: whether it is there, and the name of its interface.
const PING: i32 = i32::from_be_bytes(*b"_PNG");
pub(super) const INTERFACE: i32 = i32::from_be_bytes(*b"_NTF");
/// A flag of a call that a service makes in the name of the system. Services run in the processes of the app, so nobody else can
/// say it. Android uses no flag with this bit.
const FOR_SYSTEM: i32 = 1 << 30;
/// What `IBinder` says in the place of an answer.
const UNKNOWN_TRANSACTION: i32 = -74;
const DEAD_OBJECT: i32 = -32;
const FAILED_TRANSACTION: i32 = i32::MIN + 2;
/// A call that fails with more data than this was too large, and with less the other process has probably ended.
const LARGE: usize = 200 * 1024;
/// As much as the main thread of an app has.
const STACK: usize = 8 << 20;

/// The way of a runtime to the other processes.
#[derive(Default)]
pub(crate) struct Remote(OnceLock<Way>);

#[derive(Clone)]
struct Way {
    binder: Arc<Binder>,
    own: Arc<Own>,
}

/// The objects of this process that others have, or that are on their way to them.
struct Own {
    vm: Weak<Vm>,
    held: Mutex<HashMap<u64, Held>>,
    /// Who waits for the end of another process.
    links: Mutex<HashMap<u64, Link>>,
    /// Services here that wait for the end of the app in this process, whose runtime can go on without it.
    ends: Mutex<Vec<End>>,
    last_number: AtomicU64,
}

struct Held {
    object: Thing,
    count: usize,
}

#[derive(Clone)]
enum Thing {
    Java(Arc<Global>),
    /// Other processes take it from here, and nobody calls it.
    Host(Host),
}

/// The numbers of things of the program itself begin here. Those of binders are smaller.
const HOST: u64 = 1 << 63;

/// A binder of this process, and what a service does at its end.
struct End(bareapk_vm::Weak, Box<dyn FnOnce(&Env) + Send + Sync>);

struct Link {
    /// The number of the [`Proxy`] that has it.
    of: u64,
    handle: Handle,
    recipient: Recipient,
}

enum Recipient {
    /// An `IBinder.DeathRecipient`.
    Java(Arc<Global>),
    Rust(Box<dyn FnOnce(&Env) + Send + Sync>),
}

/// The native part of a `BinderProxy`. It has the handle for as long as the Java object lives.
pub(super) struct Proxy {
    /// A handle can have two of these for a moment, when it arrives again.
    number: u64,
    way: Way,
    handle: Handle,
    /// The name of its interface never changes.
    interface: OnceLock<String>,
}

/// Lets the process of this runtime call others, and answer them. Each runtime does this once, before its main thread runs code
/// of the app.
pub(crate) fn open(vm: &Arc<Vm>) -> bool {
    let own = Arc::new(Own {
        vm: Arc::downgrade(vm),
        held: Mutex::default(),
        links: Mutex::default(),
        ends: Mutex::default(),
        last_number: AtomicU64::new(0),
    });
    let Some(binder) = vm.os().open_binder(own.clone()) else { return false };
    vm.extension::<Remote>().0.set(Way { binder, own }).is_ok()
}

/// For a runtime that has ended: lets go of what others had of it, and of all that waits for the end of others. The kernel has this
/// side still, and what it holds can hold the kernel.
pub(crate) fn end(vm: &Vm) {
    if let Some(way) = vm.extension::<Remote>().0.get() {
        let held = std::mem::take(&mut *way.own.held.lock());
        let links = std::mem::take(&mut *way.own.links.lock());
        let ends = std::mem::take(&mut *way.own.ends.lock());
        drop((held, links, ends));
    }
}

fn way(env: &Env) -> Option<Way> {
    env.vm().extension::<Remote>().0.get().cloned()
}

/// Lets all processes find this binder as their service manager, until the app ends. False when there is one already.
pub(crate) fn become_manager(env: &Env, object: Ref) -> Result<bool, Thrown> {
    let Some(way) = way(env) else { return Ok(false) };
    let number = way.own.hold(env, object)?;
    let is_new = env.blocking(|| way.binder.become_manager(number));
    if !is_new {
        way.own.let_go(number);
    }
    Ok(is_new)
}

/// The binder that another process has given to [`become_manager`], and null when none has.
pub(crate) fn manager(env: &Env) -> Result<Ref, Thrown> {
    match way(env) {
        Some(way) if way.binder.is_alive(MANAGER) => way.proxy(env, MANAGER),
        _ => Ok(Ref::NULL),
    }
}

/// What `write` writes into a `Parcel`, for another process of the app that may not have begun yet.
pub(crate) fn pack(env: &Env, write: impl FnOnce(Ref) -> Result<(), Thrown>) -> Result<Packed, Thrown> {
    let Some(way) = way(env) else { return Err(env.throw_state("this process calls no others")) };
    let java: Ref = env.call_static("android/os/Parcel", "obtain", "()Landroid/os/Parcel;", ())?;
    write(java)?;
    let mut holds = Holds::default();
    let message = parcel::of_object(env, java)?.to_message(env, |object| way.name(env, object, &mut holds));
    let packed = message.map(|message| env.blocking(|| way.binder.pack(&message)));
    holds.0.into_iter().for_each(|number| way.own.let_go(number));
    env.call::<()>(java, "recycle", "()V", ())?;
    packed?.map_err(|failure| failed(env, failure, 0))
}

/// Gives the `Parcel` of another process to `read`. What was read can still read from it later, so it is not recycled.
pub(crate) fn unpack<R>(
    env: &Env,
    packed: Packed,
    read: impl FnOnce(Ref) -> Result<R, Thrown>,
) -> Result<R, Thrown> {
    let Some(way) = way(env) else { return Err(env.throw_state("this process calls no others")) };
    let take = |message| env.managed(|| way.receive(env, message));
    let content = env.blocking(|| way.binder.unpack(packed, take));
    let content = content.map_err(|failure| failed(env, failure, 0))??;
    let java: Ref = env.call_static("android/os/Parcel", "obtain", "()Landroid/os/Parcel;", ())?;
    parcel::of_object(env, java)?.replace(content);
    read(java)
}

/// Runs something with the object behind a binder of another process, in the runtime that has it. None for a binder of this process,
/// and for an object that is gone.
pub(crate) fn at_owner<R>(
    env: &Env,
    binder: Ref,
    run: impl FnOnce(&Env, Ref) -> Result<R, Thrown>,
) -> Result<Option<R>, Thrown> {
    let Some(proxy) = proxy_of(env, binder)? else { return Ok(None) };
    let Some((pid, number)) = proxy.way.binder.owner(proxy.handle) else { return Ok(None) };
    let Some(vm) = session(env).processes.runtime(pid) else { return Ok(None) };
    let done = env.blocking(|| {
        let there = vm.attach_java("visitor", true).map_err(|e| e.to_string())?;
        let Some(Thing::Java(object)) = way(&there).and_then(|way| way.own.object(number)) else {
            return Ok(None);
        };
        run(&there, object.get(&there)).map(Some).map_err(|thrown| there.describe(there.catch(thrown)))
    });
    done.map_err(|why: String| env.throw_state(&why))
}

/// Calls `f` on a thread of this runtime when the process of a binder ends, at once when it has ended. For a binder of this process it
/// is the end of the app here, if the runtime goes on then. The caller keeps the binder as long as it wants to hear of that, because
/// one that is collected tells nothing. `f` may hold neither the binder nor what has it.
pub(crate) fn when_gone(
    env: &Env,
    binder: Ref,
    f: impl FnOnce(&Env) + Send + Sync + 'static,
) -> Result<(), Thrown> {
    if let Some(proxy) = proxy_of(env, binder)? {
        return proxy.link(env, Recipient::Rust(Box::new(f))).map_err(|failure| failed(env, failure, 0));
    }
    let session = session(env);
    // Another process can come later, and the first one goes on for that.
    let can_outlive = session.other().is_none() && processes::can_split(&session);
    if let Some(way) = way(env).filter(|_| can_outlive && !binder.is_null()) {
        let new = End(env.weak(binder), Box::new(f));
        let gone: Vec<End> = {
            let mut ends = way.own.ends.lock();
            // Those whose binder nobody has any more go whenever the list has no room left.
            let is_gone = |end: &mut End| end.0.get(env).is_none();
            let is_full = ends.len() == ends.capacity();
            let gone = if is_full { ends.extract_if(.., is_gone).collect() } else { Vec::new() };
            if is_full {
                let wanted = ends.len().max(16);
                ends.reserve(wanted);
            }
            ends.push(new);
            gone
        };
        drop(gone);
    }
    Ok(())
}

/// The app has no process here any more, and the runtime goes on. For the others all binders are dead that `stays` does not want.
pub(crate) fn end_objects(env: &Env, stays: impl Fn(&Env, Ref) -> bool) -> Result<(), Thrown> {
    let Some(way) = way(env) else { return Ok(()) };
    let held: Vec<(u64, Thing)> =
        way.own.held.lock().iter().map(|(number, held)| (*number, held.object.clone())).collect();
    let is_gone = |thing: &Thing| matches!(thing, Thing::Java(object) if !stays(env, object.get(env)));
    let gone: Vec<u64> = held.iter().filter(|(_, thing)| is_gone(thing)).map(|(number, _)| *number).collect();
    env.blocking(|| way.binder.end_objects(&gone));
    let gone: Vec<_> = {
        let mut held = way.own.held.lock();
        gone.iter().filter_map(|number| held.remove(number)).collect()
    };
    drop(gone);
    let ends = std::mem::take(&mut *way.own.ends.lock());
    for End(binder, f) in ends {
        if binder.get(env).is_some_and(|binder| !stays(env, binder)) {
            f(env);
        }
    }
    Ok(())
}

/// Objects that stay until a message with them has arrived.
#[derive(Default)]
struct Holds(Vec<u64>);

impl Own {
    /// Keeps an object, and gives its number.
    fn hold(&self, env: &Env, object: Ref) -> Result<u64, Thrown> {
        let number = binder::number(env, object)?;
        // The handle is made first, because no lock may be held while the collector could run.
        let object = Thing::Java(Arc::new(env.global(object)));
        let mut held = self.held.lock();
        held.entry(number).or_insert(Held { object, count: 0 }).count += 1;
        Ok(number)
    }

    /// The same for something of the program itself, which has a new number each time.
    fn hold_host(&self, host: Host) -> u64 {
        let number = HOST | self.next_number();
        self.held.lock().insert(number, Held { object: Thing::Host(host), count: 1 });
        number
    }

    fn let_go(&self, number: u64) {
        let gone = {
            let mut held = self.held.lock();
            let Some(one) = held.get_mut(&number) else { return };
            one.count -= 1;
            if one.count == 0 { held.remove(&number) } else { None }
        };
        drop(gone);
    }

    /// A number for something that the transport or this file must find again.
    fn next_number(&self) -> u64 {
        self.last_number.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn object(&self, number: u64) -> Option<Thing> {
        self.held.lock().get(&number).map(|held| held.object.clone())
    }
}

impl Way {
    /// What something in a parcel is for another process.
    fn name(&self, env: &Env, object: Shared, holds: &mut Holds) -> Result<Object, Thrown> {
        let number = match object {
            Shared::Binder(object) => match proxy_of(env, object)? {
                Some(proxy) => return Ok(Object::Handle(proxy.handle)),
                None => self.own.hold(env, front::behind(env, object)?.unwrap_or(object))?,
            },
            Shared::Host(host) => self.own.hold_host(host),
        };
        holds.0.push(number);
        Ok(Object::Own(number))
    }

    /// What something in a message that has arrived is here. A handle in it belongs to the caller.
    fn object(&self, env: &Env, object: Object) -> Result<Option<parcel::Object>, Thrown> {
        Ok(match object {
            Object::Own(number) => self.own.object(number).map(|thing| match thing {
                Thing::Java(object) => parcel::Object::Binder(object),
                Thing::Host(host) => parcel::Object::Host(host),
            }),
            Object::Handle(handle) => Some(match self.binder.host_object(handle) {
                Some(host) => {
                    // Nobody needs the handle any more: the parcel has the thing itself.
                    env.blocking(|| self.binder.release(handle));
                    parcel::Object::Host(host)
                }
                None => parcel::Object::Binder(Arc::new(env.global(self.proxy(env, handle)?))),
            }),
            Object::File(_) => None,
        })
    }

    /// The only `BinderProxy` of a handle. Takes one of the handles that the process has got.
    fn proxy(&self, env: &Env, handle: Handle) -> Result<Ref, Thrown> {
        let number = self.own.next_number();
        let data = Peer::new(env, Proxy { number, way: self.clone(), handle, interface: OnceLock::new() });
        let descriptor = "(JJ)Landroid/os/BinderProxy;";
        // The class looks for an object with the second number, which must not be zero.
        let found = env
            .call_static::<Ref>(
                "android/os/BinderProxy",
                "getInstance",
                descriptor,
                (data.raw(), i64::from(handle.0) + 1),
            )
            .and_then(|object| Ok((object, env.field::<i64>(object, "mNativeData")? == data.raw())));
        match found {
            Ok((object, true)) => Ok(object),
            // It was there already, with a handle of its own.
            Ok((object, false)) => {
                data.free();
                Ok(object)
            }
            Err(thrown) => {
                data.free();
                Err(thrown)
            }
        }
    }

    /// Turns what has arrived into a parcel.
    fn receive(&self, env: &Env, message: Message) -> Result<Parcel, Thrown> {
        Parcel::from_message(env, message, |object| self.object(env, object))
    }

    /// Gives back what came with a message that nobody reads.
    fn drop_message(&self, env: &Env, message: Message) {
        for (_, object) in message.objects {
            match object {
                Object::Own(_) => {}
                Object::Handle(handle) => self.binder.release(handle),
                Object::File(fd) => drop(env.vm().os().close(fd)),
            }
        }
    }

    /// Calls an object of another process. The answer is a parcel, which is empty after a one-way call.
    fn call(
        &self,
        env: &Env,
        handle: Handle,
        code: i32,
        flags: i32,
        data: &Parcel,
    ) -> Result<Result<Parcel, Failure>, Thrown> {
        let mut holds = Holds::default();
        let message = data.to_message(env, |object| self.name(env, object, &mut holds));
        // The other process can need this thread for a call back, and a collection of this one must not wait for it.
        let answer = message.map(|message| {
            env.blocking(|| {
                let take = |answer| env.managed(|| self.receive(env, answer));
                self.binder.call_then(handle, code as u32, flags as u32, &message, take)
            })
        });
        holds.0.into_iter().for_each(|number| self.own.let_go(number));
        match answer? {
            Ok(parcel) => Ok(Ok(parcel?)),
            Err(failure) => Ok(Err(failure)),
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let gone: Vec<Link> = {
            // Nobody can hear of the end of an object that is gone itself.
            let mut links = self.way.own.links.lock();
            let mine: Vec<u64> =
                links.iter().filter(|(_, l)| l.of == self.number).map(|(cookie, _)| *cookie).collect();
            let end = |cookie: &u64| {
                self.way.binder.unlink_to_death(self.handle, *cookie);
                links.remove(cookie)
            };
            mine.iter().filter_map(end).collect()
        };
        drop(gone);
        // The process that has the object can need a new thread to hear of this.
        outside(|| self.way.binder.release(self.handle));
    }
}

impl Proxy {
    fn link(&self, env: &Env, recipient: Recipient) -> Result<(), Failure> {
        let Way { binder, own } = &self.way;
        let cookie = own.next_number();
        let old = own.links.lock().insert(cookie, Link { of: self.number, handle: self.handle, recipient });
        drop(old);
        env.blocking(|| binder.link_to_death(self.handle, cookie)).inspect_err(|_| {
            let gone = own.links.lock().remove(&cookie);
            drop(gone);
        })
    }
}

/// The native part of a `BinderProxy` of another process. None for every other object, also for the tokens of the system.
fn proxy_of(env: &Env, object: Ref) -> Result<Option<Peer<Proxy>>, Thrown> {
    if !env.is_instance(object, env.find_class("android/os/BinderProxy")?) {
        return Ok(None);
    }
    Ok(Peer::from_raw(env, env.field::<i64>(object, "mNativeData")?))
}

/// `BinderProxy.transactNative`.
pub(super) fn transact(
    env: &Env,
    this: Ref,
    code: i32,
    data: Ref,
    reply: Ref,
    flags: i32,
) -> Result<bool, Thrown> {
    let Some(proxy) = proxy_of(env, this)? else {
        return Ok(front::transact(env, this, code, data, reply, flags)?.unwrap_or(false));
    };
    if data.is_null() {
        return Err(env.throw_null("data"));
    }
    let data = parcel::of_object(env, data)?;
    let reply = reply.non_null().map(|reply| parcel::of_object(env, reply)).transpose()?;
    let for_system = if binder::is_system(env) { FOR_SYSTEM } else { 0 };
    match proxy.way.call(env, proxy.handle, code, flags & !FOR_SYSTEM | for_system, &data)? {
        Ok(answer) => {
            if let Some(reply) = reply.filter(|_| flags as u32 & ONE_WAY == 0) {
                reply.replace(answer);
            }
            Ok(true)
        }
        Err(Failure::Status(UNKNOWN_TRANSACTION)) => Ok(false),
        Err(failure) => Err(failed(env, failure, data.len())),
    }
}

/// An exception without a message, which apps can tell from one with an empty message.
fn bare(env: &Env, class: &str) -> Thrown {
    match env.new_object(class, "()V", ()) {
        Ok(exception) => env.throw_object(exception),
        Err(thrown) => thrown,
    }
}

/// What `transact` throws, as on a device.
fn failed(env: &Env, failure: Failure, size: usize) -> Thrown {
    let status = match failure {
        Failure::Dead => DEAD_OBJECT,
        Failure::Status(status) => status,
        Failure::Unknown | Failure::TooLarge | Failure::NoThread => FAILED_TRANSACTION,
    };
    match status {
        DEAD_OBJECT => bare(env, "android/os/DeadObjectException"),
        FAILED_TRANSACTION if failure == Failure::TooLarge || size > LARGE => {
            let message = format!("data parcel size {size} bytes");
            env.throw("android/os/TransactionTooLargeException", &message)
        }
        FAILED_TRANSACTION => env.throw(
            "android/os/DeadObjectException",
            "Transaction failed on small parcel; remote process probably died, but this could also be caused by running out \
             of binder buffer space",
        ),
        -12 => bare(env, "java/lang/OutOfMemoryError"),
        -22 => bare(env, "java/lang/IllegalArgumentException"),
        -1 => bare(env, "java/lang/SecurityException"),
        other => env.throw("java/lang/RuntimeException", &format!("Unknown binder error code. {other:#x}")),
    }
}

/// `BinderProxy.pingBinder`.
pub(super) fn ping(env: &Env, this: Ref) -> Result<bool, Thrown> {
    let Some(proxy) = proxy_of(env, this)? else { return Ok(true) };
    Ok(proxy.way.call(env, proxy.handle, PING, 0, &Parcel::new(env))?.is_ok())
}

pub(super) fn is_alive(env: &Env, this: Ref) -> Result<bool, Thrown> {
    Ok(proxy_of(env, this)?.is_none_or(|proxy| proxy.way.binder.is_alive(proxy.handle)))
}

/// `BinderProxy.getInterfaceDescriptor`: the name that the other process gives, and nothing when it does not answer.
pub(super) fn interface(env: &Env, this: Ref) -> Result<Ref, Thrown> {
    let Some(proxy) = proxy_of(env, this)? else {
        return env.new_string(&front::interface(env, this)?.unwrap_or_default());
    };
    if let Some(known) = proxy.interface.get() {
        return env.new_string(known);
    }
    let Ok(answer) = proxy.way.call(env, proxy.handle, INTERFACE, 0, &Parcel::new(env))? else {
        return env.new_string("");
    };
    let name = answer.read_text().unwrap_or_default();
    env.new_string(proxy.interface.get_or_init(|| name))
}

/// `BinderProxy.linkToDeath`.
pub(super) fn link(env: &Env, this: Ref, recipient: Ref) -> Result<(), Thrown> {
    if recipient.is_null() {
        return Err(env.throw_null("recipient"));
    }
    let Some(proxy) = proxy_of(env, this)? else { return Ok(()) };
    if !proxy.way.binder.is_alive(proxy.handle) {
        return Err(failed(env, Failure::Dead, 0));
    }
    let recipient = Recipient::Java(Arc::new(env.global(recipient)));
    proxy.link(env, recipient).map_err(|failure| failed(env, failure, 0))
}

/// `BinderProxy.unlinkToDeath`. False when the other process has ended already.
pub(super) fn unlink(env: &Env, this: Ref, recipient: Ref) -> Result<bool, Thrown> {
    let Some(proxy) = proxy_of(env, this)? else { return Ok(true) };
    let Way { binder, own } = &proxy.way;
    // The newest link with the recipient, as they can be many.
    let found = {
        let links = own.links.lock();
        let is_it = |link: &Link| match &link.recipient {
            Recipient::Java(known) => link.of == proxy.number && known.get(env) == recipient,
            Recipient::Rust(_) => false,
        };
        links.iter().filter(|(_, link)| is_it(link)).map(|(cookie, _)| *cookie).max()
    };
    match found {
        Some(cookie) if binder.unlink_to_death(proxy.handle, cookie) => {
            let gone = own.links.lock().remove(&cookie);
            drop(gone);
            Ok(true)
        }
        _ if !binder.is_alive(proxy.handle) => Ok(false),
        _ => Err(env.throw("java/util/NoSuchElementException", "Death link does not exist")),
    }
}

impl Own {
    /// Runs code of Java on a thread that the transport has lent.
    fn with<R>(&self, f: impl FnOnce(&Env, &Way) -> R) -> Option<R> {
        let vm = self.vm.upgrade()?;
        let env = vm.current()?;
        env.managed(|| {
            let way = way(env)?;
            Some(f(env, &way))
        })
    }

    fn answer(&self, env: &Env, way: &Way, call: Incoming) -> Result<Message, i32> {
        let Some(Thing::Java(object)) = self.object(call.object) else {
            way.drop_message(env, call.data);
            return Err(UNKNOWN_TRANSACTION);
        };
        if call.code as i32 == PING {
            way.drop_message(env, call.data);
            return Ok(Message::default());
        }
        let data = match way.receive(env, call.data) {
            Ok(data) => Peer::new(env, data),
            Err(thrown) => return Err(uncaught(env, thrown)),
        };
        let reply = Peer::new(env, Parcel::new(env));
        let flags = call.flags as i32;
        let caller = if flags & FOR_SYSTEM == 0 {
            Caller { pid: call.pid, uid: call.uid as i32 }
        } else {
            let pid = if call.flags & ONE_WAY == 0 { binder::SYSTEM_PID } else { 0 };
            Caller { pid, uid: binder::SYSTEM_UID }
        };
        let done = binder::for_caller(env, caller, || {
            // The parcels of Java around these two do not own them.
            let arguments = (call.code as i32, data.raw(), reply.raw(), flags & !FOR_SYSTEM);
            let object = services::that_unpacks(env, call.object, object.get(env))?;
            env.call::<bool>(object, "execTransact", "(IJJI)Z", arguments)
        });
        data.free();
        let answer = match done {
            Ok(true) => {
                let mut holds = Holds::default();
                let message = reply.take_message(env, |object| way.name(env, object, &mut holds));
                message.map_err(|thrown| {
                    holds.0.into_iter().for_each(|number| self.let_go(number));
                    uncaught(env, thrown)
                })
            }
            Ok(false) => Err(UNKNOWN_TRANSACTION),
            Err(thrown) => Err(uncaught(env, thrown)),
        };
        reply.free();
        answer
    }
}

/// `Binder` writes what its code throws into the answer. What comes out of it all the same has no way to the caller.
fn uncaught(env: &Env, thrown: Thrown) -> i32 {
    let thrown = env.catch(thrown);
    if env.is_leaving() {
        // The process has ended in the middle of the call.
        return DEAD_OBJECT;
    }
    let what = env.describe(thrown);
    let text = format!(
        "*** Uncaught remote exception!  (Exceptions are not yet supported across processes.)\n{what}"
    );
    session(env).log_error("JavaBinder", &text);
    UNKNOWN_TRANSACTION
}

impl Side for Own {
    fn start_thread(&self, name: &str, work: Box<dyn FnOnce() + Send>) -> bool {
        let Some(vm) = self.vm.upgrade() else { return false };
        let (tell, told) = std::sync::mpsc::sync_channel(1);
        let own_name = name.to_owned();
        let run = move || {
            let attached = vm.attach_java(&own_name, true);
            // The one who started this thread can be gone.
            let _ = tell.send(attached.is_ok());
            if let Ok(env) = attached {
                env.blocking(work);
            }
        };
        bareapk_mem::spawn(name, STACK, run).is_ok() && told.recv() == Ok(true)
    }

    fn call(&self, call: Incoming) -> Result<Message, i32> {
        self.with(|env, way| self.answer(env, way, call)).unwrap_or(Err(DEAD_OBJECT))
    }

    fn answered(&self, answer: Message) {
        let vm = self.vm.upgrade();
        for (_, object) in answer.objects {
            match object {
                Object::Own(number) => self.let_go(number),
                // It is that of a proxy, which has it still.
                Object::Handle(_) => {}
                Object::File(fd) => drop(vm.as_ref().map(|vm| vm.os().close(fd))),
            }
        }
    }

    fn host_object(&self, number: u64) -> Option<Host> {
        // The number of a binder says at once that it is none.
        if number & HOST == 0 {
            return None;
        }
        match self.object(number)? {
            Thing::Host(host) => Some(host),
            Thing::Java(_) => None,
        }
    }

    fn keep(&self, number: u64) {
        // The message that takes it to the others holds it at this moment.
        if let Some(held) = self.held.lock().get_mut(&number) {
            held.count += 1;
        }
    }

    fn release(&self, number: u64) {
        self.let_go(number);
    }

    fn died(&self, cookie: u64) {
        let Some(Link { handle, recipient, .. }) = self.links.lock().remove(&cookie) else { return };
        self.with(|env, _| {
            let recipient = match recipient {
                Recipient::Java(recipient) => recipient,
                Recipient::Rust(f) => return f(env),
            };
            // The proxy is there, or its end would have taken the link away. No number here means that it has gone since then.
            let arguments = (0i64, i64::from(handle.0) + 1);
            let proxy = env.call_static::<Ref>(
                "android/os/BinderProxy",
                "getInstance",
                "(JJ)Landroid/os/BinderProxy;",
                arguments,
            );
            let told = proxy.and_then(|proxy| {
                let descriptor = "(Landroid/os/IBinder$DeathRecipient;Landroid/os/IBinder;)V";
                let arguments = (recipient.get(env), proxy);
                env.call_static::<()>("android/os/BinderProxy", "sendDeathNotice", descriptor, arguments)
            });
            if let Err(thrown) = told {
                uncaught(env, thrown);
            }
        });
    }
}
