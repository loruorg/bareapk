---
title: Native methods
description: How to write the native methods and services of Android in Rust.
order: 30
---

Java code of the platform calls native methods for everything below it. In BareAPK those methods are Rust functions.
This file shows how to write them. The types are in the crate `bareapk-vm`, and their documentation has the details.

## A first native method

The Java side is in the platform image, for example `android.os.SystemClock.uptimeMillis()J`. The Rust side is a
function and an entry in the registry:

```rust
use bareapk_vm::{Env, Ref, Registry, Thrown};

fn uptime_millis(env: &Env) -> i64 {
    clock(env).uptime_millis()
}

pub fn register(reg: &mut Registry) {
    reg.class("android/os/SystemClock").method("uptimeMillis", "()J", uptime_millis);
}
```

- The first argument is always `&Env`, the environment of the calling thread.
- For a method that is not static, the next argument is `this: Ref`. A static method gets no class.
- The other arguments follow in the order of the descriptor.
- Each crate has one `pub fn register(reg: &mut Registry)`. Whoever starts the runtime calls all of them before
  `Vm::start`.

The runtime compares the types of the Rust function with the descriptor when the method is first called. A difference is
an `InternalError` that names both. `Registry::check(&env)` compares all entries at once. Call it in a test, with the
image that `BAREAPK_IMAGE` names, so a typing error in a name or descriptor shows there.

| Java | Rust argument | Rust result |
|---|---|---|
| `boolean` | `bool` | `bool` |
| `byte` `short` `int` `long` | `i8` `i16` `i32` `i64` | the same |
| `char` | `u16` | `u16` |
| `float` `double` | `f32` `f64` | the same |
| any object or array | `Ref` | `Ref`, `Option<Ref>` |
| `String` | `String` (null throws), `Option<String>` | `String`, `&str`, `Option<String>` |
| a `long` that names a Rust value | `Peer<T>`, `Option<Peer<T>>` | `Peer<T>` |
| `void` | | `()` |

Each result can also be `Result<T, Thrown>`.

`replace` in place of `method` puts Rust code in the place of a method that has code in the DEX file. Use it for speed, or
where the Java code depends on something that BareAPK does not have.

## References and the collector

`Ref` is a reference to an object, or null. Objects never move. The collector finds references in local variables and
arguments by itself, and each object that a native method makes, or gets from a call, lives until the method returns. So
this is safe without any guard:

```rust
let list = env.new_object("java/util/ArrayList", "()V", ())?;
let text = env.new_string("hello")?;
env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (text,))?;
```

A loop that makes very many objects puts each round into `env.round(|| ...)`, which lets the new objects of that round go
at its end.

A `Ref` in a `Box`, `Vec`, `Mutex`, thread or any other place on the Rust heap is not found. An object from a field or an
array, or one that has to stay after the method, can be freed then. Use one of these there:

- `env.global(r)` gives a `Global`. It is `Send` and `Sync`, and keeps the object alive.
- `env.weak(r)` gives a `Weak`, whose `get` returns None after the object is gone.
- `env.ref_vec()` gives a list for one function that collects references. `to_array` makes a Java array of it.

## Exceptions

A function that can throw returns `Result<T, Thrown>`:

```rust
fn open(env: &Env, path: String) -> Result<i32, Thrown> {
    if path.is_empty() {
        return Err(env.throw("java/io/FileNotFoundException", "no path"));
    }
    ...
}
```

`Thrown` is proof that an exception is pending on this thread. Only `Env` makes one, so an error cannot be forgotten and a
wrong success cannot be reported. Return it with `?`. To handle an exception, end it with `env.catch(thrown)`, which gives
the object. While one is pending, call no Java code. `throw_null`, `throw_argument`, `throw_state` and `throw_io` are
short forms for common classes.

## Fields, calls, classes

```rust
let fd: i32 = env.field(file, "descriptor")?;                    // private fields too
env.set_field(file, "descriptor", -1)?;
let out: Ref = env.static_field("java/lang/System", "out")?;
let size: i32 = env.call(list, "size", "()I", ())?;              // the class of the object decides
let max: i32 = env.call_static("java/lang/Math", "max", "(II)I", (1, 2))?;
let class = env.find_class("android/graphics/Rect")?;            // boot class path
let class = env.find_class_in(loader, "com/example/View")?;      // as a ClassLoader sees it
```

Names have slashes, as in descriptors. Look-ups by name take well below a microsecond after the first time. Code that runs
for each pixel or each frame a thousand times keeps the answer: `env.field_id::<f32>(class, "left")` and
`env.method_id(method)` give small values that can be stored, and `env.get(object, id)` reads a field like plain memory.

Do not store `&Class` or `&Method`. They borrow from the runtime.

## Arrays and strings

```rust
let bytes = env.elements::<i8>(array)?;           // in place
bytes.read(offset, &mut buffer);                  // copies out
let part = env.array_range::<i32>(array, start, count)?;   // checks what Java code passed, and throws
let made = env.new_array_from(&[1i32, 2, 3])?;
```

`as_ptr`, `as_slice` and `as_mut_slice` give the memory itself. It stays where it is as long as the array lives. The slices
are `unsafe`, because other threads can write to an array at any time.

`env.text(s)` gives the units of a string without a copy, 8-bit or 16-bit ones. `String` as an argument is a copy that
replaces lone surrogates.

`env.inet_address(object)` reads a `java.net.InetAddress` as an `IpAddr` and a scope, and `env.new_inet_address(ip, scope)`
makes one.

## Native objects: `Peer`

Many platform classes keep the address of a C++ object in a `long`. Here it is the name of a Rust value:

```rust
struct Path { ops: Mutex<Vec<Op>> }

fn n_init(env: &Env) -> Peer<Path> { Peer::new(env, Path::default()) }
fn n_line_to(_: &Env, path: Peer<Path>, x: f32, y: f32) { path.ops.lock().push(Op::Line(x, y)); }
fn n_finalizer(env: &Env) -> i64 { Peer::<Path>::finalizer(env) }
```

The value must be `Send + Sync`, because Java objects are shared. A number that was freed, or that names another type,
throws `IllegalStateException` with the names of both types. `finalizer` is the answer for `nGetNativeFinalizer` methods:
`NativeAllocationRegistry` frees the value through it after its Java object is dead. Without a registry, call
`peer.free()` or `env.free_peer(raw)`. For functions that do more than free one value, `vm.add_free_function` gives a
number.

## Waiting

A native method runs in managed code, and a collection waits for it. Everything that can take long goes into `blocking`:

```rust
let data = env.blocking(|| socket.read(&mut buffer))?;
```

Inside of the closure, use no `Ref` and no `Env` method that touches objects. Copy bytes from and to arrays before and
after. Code in there that must call Java again uses `env.managed(|| ...)`. A long loop that computes calls
`env.safepoint()` now and then.

Hold no lock while you call Java code or allocate. A collection stops all threads, and a thread that waits for your lock in
managed code never stops.

## Threads

A Java thread is a host thread. Another host thread joins with `vm.attach_java("name", true)`. The guard that it returns is
the `Env` of that thread, and dropping it leaves. References go to other threads as `Global`.

## State of a crate

There are no globals: several runtimes can live in one process. State hangs on the runtime:

```rust
#[derive(Default)]
struct Looper { queues: Mutex<Vec<Queue>> }

let state = env.vm().extension::<Looper>();        // made when it is first asked for
```

`extension_or` takes a function for state that needs arguments. The Linux of the session is `env.vm().os()`.

## System services

A service is a Rust type. `Service` makes a class for it at run time, which extends `android.os.Binder` and implements the
AIDL interface:

```rust
#[derive(Default)]
struct Clipboard { text: Mutex<Option<String>> }

impl Clipboard {
    fn has_text(&self, _env: &Env) -> bool { self.text.lock().is_some() }
}

let object = Service::new("bareapk/Clipboard", "android/os/Binder", &["android/content/IClipboard"], Clipboard::default())
    .method("hasClipboardText", Clipboard::has_text)
    .build(env)?;
```

- Methods bind by name. The Rust function gets the first arguments of the Java method and can leave out the rest. The
  types that it takes must match, so one function serves several API levels.
- `build` throws if a function has a name that the interface lacks, or types that do not fit.
- A method that has no function returns zero, false or null, and is counted.
- To decide at run time, implement `Dispatch` and use `env.make_class`. An `Invocation` has the method and typed access to
  its arguments.

## What is missing

A native method that nobody has written throws `UnsatisfiedLinkError` with its full name. `vm.missing()` lists these and the
service methods without a function, with the number of calls. `vm.note_missing(name)` adds something of your own. Never
return made-up success without it.

## Tools for finding problems

`cargo run -p bareapk-vm --example run -- --image DIR app.dex Main` runs a program without an app around it. More options:

- `--missing` prints what was called and is not written.
- `--unwritten core-oj core-libart` prints all native methods of these DEX files that have no function, called or not.
- `--jit off` leaves all code to the interpreter, and `--jit all` compiles each method before its first call. When a
  program behaves differently in one of them, the fault is in the compiler.
- `--jit-log` prints what was compiled, and `--explain Main.work` prints the machine code of matching methods.
- `--watch 10` prints where all threads are after 10 seconds. A program gets the same text from `vm.describe_threads()`.

## Guest libraries and JNI

`vm.set_native_linker` takes a `NativeLinker`. It gets `System.loadLibrary`, and each native method that the registry does
not have. It answers with `NativeCode::raw`, which gets the method and its raw argument words. `env.set_native` is
`RegisterNatives`. Raw values have 32 bits for everything but `long` and `double`, and `Ref::offset` and `Ref::from_offset`
convert references.

`bareapk-native` has the linker for the libraries of apps:

```rust
let egl = HostLibrary::new("libEGL.so").function("eglGetDisplay", |t| {
    let native = t.argument(0);
    t.give(display_for(native));
    Ok(())
});
let jni = Arc::new(Jni::new(&vm, Setup { libraries: vec![egl], ..Setup::default() }));
vm.set_native_linker(jni.clone());
```

The guest process starts with the first library of the app. Until then `jni.process()` is `None`, and an app without
machine code pays nothing.

- A library of the host takes the place of `libandroid.so`, `libEGL.so`, `libGLESv2.so` and the others
  that apps may link with. Each has all names of the file in the image. A function that nobody has given returns zero, and
  `process.missing()` lists it with the number of calls. A library is made when the guest opens it, so many functions cost
  nothing in an app that does not link with them.
- A function takes integers and addresses with `argument(i)`, and floating point numbers with `float_argument(i)` and
  `double_argument(i)`. Each kind has its own count. The results go to `give` and `give_float`.
- A guest address is an address of the host. `user::read`, `user::write` and `user::buffer` return an error when the address
  is wrong. A pointer without that check ends the session when an app passes a bad one.
- `process.host_function("libEGL.so", "eglSwapBuffers")` is the address for `eglGetProcAddress`. `process.add_function` makes
  an address for a function without a name.
- `thread.call(address, &[a, b])` runs a guest function, for example a callback.
- `HostLibrary::pointer(name, bytes)` adds a variable that points at some bytes, such as an identifier. `HostLibrary::names`
  adds functions without code to a library that the image does not have.
- `Objects<T>` gives guest code names for Rust values. A name looks like an address, but it is only looked up, so a wrong one
  finds nothing. `lend` counts the names that guest code has to give back with `release`.
- A guest can have addresses of 32 bits. It cannot reach memory of the session then, so everything that it gets an address
  of comes from `thread.lend(bytes)` or `process.lend(bytes)`. The memory stays until the `Loan` is dropped. Addresses in
  structures are written with `thread.write_address`, which knows their size.
- A function with an argument of 64 bits or with a floating point number between others reads all of them in their order
  from `thread.arguments()`, with `integer`, `long`, `float` and `double`. With 32-bit registers, such an argument takes
  two, and `argument(i)` would count wrong.
- `thread.java(|java| ...)` runs a closure with the `Env` of the thread. It returns `None` when the thread is not attached.
- `os.set_log_sink` gets what the libraries write with `__android_log_print`, and `os.set_crash_log` the report of a crash.
- `jni.check_calls(true)` ends the session when a library uses a deleted reference or calls Java while an exception waits.

The libraries of the NDK are in `bareapk-framework/src/guest`: windows, assets, input, `AAudio`, OpenSL ES and `libmediandk`.
They work with the same Rust code as the Java classes. A function that has to call the app later uses `guest.worker`, which
starts a thread that can run guest code, and `Busy`, which makes the end of an object wait for a callback that still runs.

The Java code finds libraries by path: `<app>/lib/arm64` for those that an installer has unpacked, and
`base.apk!/lib/arm64-v8a` for those that lie uncompressed in the APK. The second kind is mapped from the APK.
