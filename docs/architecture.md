---
title: Architecture
description: How BareAPK runs an Android app without an emulator, and the decisions that its crates share.
order: 20
---

BareAPK runs an Android app as a normal program of the host computer. It has no guest kernel, no virtual machine and no
booted phone. One process holds a Dalvik bytecode runtime, the unchanged Android framework classes, and Rust code for
everything below them: native methods, system services, drawing, sound, files and network.

This file fixes the decisions that more than one crate depends on. Change it in the same commit as the code.

## Words

| Word | Meaning |
|---|---|
| host | the computer and system that BareAPK runs on |
| guest | code of the app or of the platform image |
| image | the folder with the platform files (framework DEX, resources, fonts, ICU data, bionic), made by `bareapk-image` |
| session | one running app: APK, data folder, device settings. One session is one host process, which can hold several processes of the app |
| profile | the data folder of a session, which locks it while it runs. Two sessions of one app with two profiles do not see each other |

## Requirements that shape the design

1. The host may be macOS, Windows or Linux, on x86-64 or arm64. Linux on riscv64 and loongarch64 also works. Each
   feature has a portable path first. A fast path for one processor or one system is an addition, never the only path.
2. All code of this repository is Rust. No C, C++ or Java in a build, no `cc`, no `bindgen`, no system library except
   those of the operating system itself. Test fixtures may be Java or C, because they stand for apps.
3. Many sessions run at the same time on one computer. No lock, port or path is global.
4. An app that uses several threads gets several processor cores.
5. The device tells the truth about itself. It has no Google services and passes no device certification.

## Crates

Arrows point from a crate to what it uses. A crate never uses one that is not listed for it.

| Crate | Contents | Uses |
|---|---|---|
| `bareapk-mem` | the allocator of the process, names for its memory, the end of the process for drivers | |
| `bareapk-control` | requests, events and screen frames between a session and its controller, and the `Engine` trait | |
| `bareapk-dex` | DEX parsing, class and code access, verifier facts, disassembler | |
| `bareapk-apk` | ZIP, binary XML, `resources.arsc`, manifest, signatures, split archives | |
| `bareapk-image` | downloads a platform package from Google and makes an image: GPT, super, sparse, ext4, EROFS, APEX | `apk` (ZIP) |
| `bareapk-gfx` | 2D drawing, paths, text (fonts, shaping, bidi, line breaks), picture files, display lists | |
| `bareapk-pdf` | writes display lists as PDF files, draws PDF pages | `gfx` |
| `bareapk-media` | audio and video containers, decoders, mixing | |
| `bareapk-shell` | Shell of the device with streams: `sh`, file and text commands, `am`, `pm`, `input`, `dumpsys`, `logcat` and others over a trait `Device` | |
| `bareapk-adb` | the device side of `adb`: keys, streams, files, `forward` and `reverse` over a `Device` of the shell | `shell`, `os`, `control` |
| `bareapk-sql` | SQL database that reads and writes SQLite 3 files: journals, planner, full-text search, JSON | |
| `bareapk-os` | the Linux that guests see: descriptors, path mapping, files, pipes, sockets, epoll, shared memory, clocks, `/proc` | |
| `bareapk-vm` | object model, heap, class linker, interpreter, threads, `java.*` natives | `dex`, `os` |
| `bareapk-jit` | DEX to machine code with Cranelift | `vm`, `dex` |
| `bareapk-native` | ELF loader, guest processors, Linux system calls, JNI | `vm`, `os` |
| `bareapk-gl` | EGL and OpenGL ES: the state, GLSL, a back end for graphics cards and one for processors, scenes for windows | |
| `bareapk-vulkan` | Vulkan for machine code: calls the Vulkan of the computer, with surfaces and swapchains of its own | |
| `bareapk-web` | web pages for `WebView`: a small engine for pages without scripts, and a browser of the host for all others | `gfx` |
| `bareapk-framework` | `android.*` natives and system services | `control`, `vm`, `jit`, `os`, `native`, `apk`, `gfx`, `pdf`, `gl`, `vulkan`, `media`, `sql`, `web` |
| `bareapk` | public API, session control, window, adb, HTTP and MCP servers, the `bareapk` program | all |
| `bareapk-ffi` | C ABI over the public API; the language bindings use it | `bareapk` |
| `bareapk-wasm` | the program for a web page: a session whose controller is the page | `framework`, `vm`, `os`, `control`, `mem` |

`dex`, `apk`, `image`, `gfx`, `media` and `sql` have no knowledge of the runtime and also build for `wasm32-unknown-unknown`.

## Platform image

The first platform is Android 14 (API 34), package `system-images;android-34;default`. Nothing in the runtime may assume
that number: ask the image. The user downloads the package from Google and accepts its license. This repository and its
releases never contain platform files.

```
image/
  image.json            format version, number of the file rules, API level, release, ABI list, source packages, parts
  files.json            size and SHA-256 of each file
  framework/*.dex       every DEX file of the boot class path, uncompressed
  framework/boot.json   those files in boot order, each with the path of its JAR on a device
  framework/resources.jar    the other files of the boot JARs, such as `security.properties`, uncompressed
  framework/optional/   DEX files of libraries that apps name in `uses-library`
  framework/libraries.json   names, files and dependencies of those libraries
  framework-res.apk
  fonts/  etc/fonts.xml  etc/font_fallback.xml
  hyphen/               hyphenation patterns
  icu/  tz/             ICU data, time zones (`tz/icu` is newer than the zones in `icu`)
  input/                key layouts and key character maps
  lib/arm64-v8a/        bionic, `linker64`, libc++, and the public libraries of the platform
  lib/x86_64/           the same, when that package was added
  lib/armeabi-v7a/      the same for 32-bit Arm, from Android 7, the last platform that has them
  etc/                  build.prop, permissions, sysconfig, compatconfig, public libraries, root certificates
  licenses/NOTICE.txt   licenses of the software in the package
```

The folder appears under its name only when it is complete. `image.json` has `version` 1. A program refuses a larger number.
`rules` is the number of the rules that choose the files, `RULES` in `bareapk-image`. It grows when the runtime needs files that
older folders do not have. A start with a smaller number, or without a file or folder that `parts` names, ends with
`setup_needed` and the command that makes the folder again. The check is one listing of the folder.

## Object model and heap

- A reference is `Ref`, a `u32` offset into one reserved address range (`Heap::base`). Zero is null. Object headers have 8
  bytes: class reference (`u32`) and lock word (`u32`). Field order and array layout follow the platform image, so
  `Unsafe` offsets work.
- Objects never move. The address of an array element stays valid while the array lives, so JNI and Rust code can use it.
- The collector marks and sweeps lines in blocks. Each thread allocates by bumping a pointer in its own block.
- Roots on machine stacks are found conservatively: each stopped thread stores its registers and gives its stack bounds,
  and a bitmap of object starts tells whether a word is an object. So Rust natives keep a `Ref` in a local variable
  without a guard, and compiled code needs no stack maps. A `Ref` that is stored outside the stack and outside the heap
  needs a `Global` or `Weak` handle. The price: compiled code can leave an old reference on its stack, and then a dead
  object stays until that method returns. Exact stack maps would make compiled code 1.3 to 2.5 times slower. Places that a
  method never writes can also have references from earlier calls. So the stack is cleared before the runtime or the
  interpreter calls compiled code with a loop (`clear_for_code`), and after each stop for a collection.
- A word counts for an object only when it lies inside of it. A whole address counts at the end too, because a loop over an array
  can have only that. Most objects do not depend on such a word. The record of a native method has its arguments until the
  method returns. `fresh.rs` has what Rust code makes, gets from a call or takes out of a handle. A reference of JNI belongs to
  the app. Machine code keeps the exact offset or an address inside of the object. What Rust code has read from a field is kept
  by its owner, and by the word only when another thread changes the field meanwhile.
- The heap range starts at an offset that small integers, colors and resource IDs do not hit. But a half of an address
  outside of the heap can look like a reference. For a large object such a half counts only near the start of the object, so
  code that works further inside must hold the whole address (`Heap::find_by_half`).
- An object that a collection has reached keeps its mark and is old. Most collections follow only new objects. They start at
  the stacks, the handles and the old objects that got a reference since the last collection. Whoever stores a reference
  writes a byte for the 512 bytes in which the object starts (`mem/cards.rs`), after the store. So the pause depends on what
  is new and alive, not on the size of the heap. The app goes on before the free memory between the objects is known: no thread
  gets a part of a used block until the collector has looked at it (`mem/heap/sweep.rs`), and takes empty blocks meanwhile. A
  collection must not touch the list of those, or an app that is always busy takes new memory until the heap is full.
  A thread that makes little garbage leaves a due collection to the others and waits for no lock of them (`Heap::may_go_on`,
  `mem/heap/reserve.rs`): on a busy computer that can take 100 ms, and `AudioTrack` has sound for 40 ms.
- Helper threads follow references only when there are many, and the collector waits only for a helper that holds objects
  (`mem/mark/helpers.rs`). A busy system can start a thread hundreds of milliseconds late, and the whole app would stand still
  for it.
- When old objects have grown by half, one thread looks at all of them while the app goes on (`Vm::collect_beside`). It stops
  the app twice: to collect the new objects, and at the end to look again at the objects that got a reference meanwhile.
  Meanwhile the app can take as much new memory as is alive, at least 64 MB. Then it waits, because on a busy computer the
  system can put the collector aside (`Heap::may_outrun`).
  It can take a note away at any moment and look at the object. So each stored reference needs a note of its own behind it,
  and machine code keeps the second of two equal notes (`set_card`), which a compiler would like to remove.
  Only an app that has no memory left stands still for a complete collection.
- A collection starts after 8 MB of new objects while an app starts, and later after 2 to 32 MB, so that collections take
  about 2 percent of the time and a pause stays below 4 ms. When an app has taken no new block for half a second, the same
  thread collects and gives free pages back to the system. It sleeps without a timer until the app takes a block again. An app
  that never stops gives back every 5 seconds the empty blocks that it has not needed in that time.
- Dead objects with a finalizer live on until one thread has run it. A thread that makes them faster than that waits for it after a
  collection, as long as finalizers end (`mem/finalizers.rs`). Native memory of Java objects counts like new objects, 256 bytes for each
  `Peer`. With 16 MB more of it than the app needs, a collection looks at all objects.
- A program that fills the heap leaves 1 MB for the `OutOfMemoryError` itself and for the code that handles it.
- In tests a second search without marks and notes follows each collection. It panics when an object is lost.

## Memory of the process

A session has one allocator on every system, `bareapk_mem::Allocator`. A thread keeps at most a few free objects, and free
pages go back to the system after 100 ms. Huge pages are off, because a session has many small areas.

Files that nobody changes are opened as `bareapk_mem::MappedFile`, so that all sessions share them. Compressed code and
tables of an app are unpacked once into the folder of its made files and mapped from there. The program on Linux has a fixed place above
4 GB, because the correction of its addresses would cost each session 2 MB.

`bareapk_mem::Rest` does work when something was not used for a while. When an app shows at most 6 pictures in 2 seconds, a
session empties its caches, packs its pictures and takes the pages of files out of its memory
(`quiet.rs`). All of it comes back on use. From then on the session has no wake-ups. An app with a cursor that blinks rests
again after 4, 16 and at last every 32 seconds. While the app plays sound there is no collection, because apps forget to keep
their players. An app that never stops takes the pages of files out of its memory after 3, 5, 8, 16, 32
and then every 64 seconds.

At the end of a rest the runtime sleeps (`Vm::sleep`). All threads stand still outside of
managed code, as for a collection. Then the changed pages of class data, of the Java heap and of the list of natives are packed
in pieces of 64 KB, and the pieces are closed (`bareapk_mem::Cold`). Of a page of the start image only the difference to the
file is packed, and free places between objects count as zeros. The world stays stopped, and the first thread that wants to run
managed code wakes the others. After that a piece comes back when a thread touches it, so a short job costs little, and what the
app does not use again stays packed. A piece of the start image comes back as a new mapping of the file that has the changes
already, and moves to its place in one step. Until then its pages look as if nobody had written to them, so the collector asks
for the packed pieces too (`Marker::scan_image`). The next sleep packs only the pieces that came back. What is still packed after 30 seconds
gets a second, tighter form, which takes too much time for each sleep. Then the private memory of guest code is packed, too
(`bareapk_os::Memory::pack`). Its threads do not stop for that: a thread that touches a piece waits until it is back. A call of
the kernel gets an error in place of a fault, so whoever passes memory of a guest to the kernel holds a `mem::Use`, and nothing
is packed meanwhile.

On Linux a word to the system is enough to drop the changes of a page of a file. On macOS the file is mapped there anew, and
`mach_vm_remap` puts a finished piece in its place, as `mremap` does on Linux. Its pages have 16 KB, so a few words change four
times as much memory as on Linux, and the packing saves more there. A page of a file that nobody has changed is not packed,
because it would become a copy that belongs to the process.

Windows cannot bring a piece back in one step, so other threads could see half of it (`bareapk_mem::COMES_ALONE`).
There all pieces come back before the first thread goes on. The memory of guest code and the images are not packed, and an app
that never stops keeps its memory as it is.

Windows has one limit for the memory that all processes may use, also when they never touch it. So large tables get their pages
at the first use there (`bareapk_mem::commit_late`).

On Linux an app that never stops gets the same after 32, 64, 128 seconds and so on. The memory of its runtime is packed in steps
(`Vm::pack_in_steps`). For each step the threads stand still for a moment, and what they use comes back at once.

The runtime does not fall asleep while a thread or the compiler works. When it wakes up and shows few pictures, it sleeps again
after a quarter of a second, and after twice as long each further time, up to 64 seconds. After a sleep of 5 seconds the first
of these times comes again. The thread of Java that watches finalizers does not wake it. Three rules make it safe:

- Code in `Env::blocking` does not use memory of the runtime. If it does while the runtime sleeps, the fault brings the piece
  back, and the test `drowsy` fails.
- The system can write to a buffer at any time without a fault. So whoever gives the address of an array away calls
  `Env::lend`, and the pages of such arrays stay as they are.
- A system call gets an error in place of a fault. So `Env::text`, `Array::as_slice` and `Env::lend` bring packed memory back
  before they return. Other code that gives an address of the heap to the system calls `Vm::bring_back`.

A session that is paused is packed after a second, too.

At the end of a session the activities save their state, and that brings back what they touch. The process then leaves without
ending its threads (`Engine::leave`, `bareapk_mem::end_process`). On a computer without free memory each page that comes back
would wait for the disk. For the same reason memory that comes ahead of its use comes in small steps, and stops coming when one
of them is slow (`bareapk_mem::populate`).

A thread that waits for more than a second gives back its free objects and the part of its stack that it does not use.

A window that rests has no pixels when they do not pack well. Its display list draws them again (`Sheet`).

`bareapk memory APP.apk --code` prints what the memory of an app is used for.

## Threads

A Java thread is a host thread. A thread is in one of two states. In `Managed` it may touch the heap and it polls for
safepoints (method entry, loop back edge, allocation, return from a native). In `Native` it does not touch the heap, and
the collector does not wait for it. Every blocking host call happens in `Native`.

A disk that other programs keep busy answers after seconds. A thread that waits for it in `Managed` holds up a collection, and with
it all threads. So code with an `Env` goes to files through `Env::disk`, and other code through `outside` or `save`. The lowest calls
do not leave `Managed` by themselves: their caller can hold a lock, and would then wait for a collection that waits for the next
one at this lock. In a build with debug assertions they panic instead (`waits.rs` in `bareapk-os`, `vfs.rs` in `bareapk-sql`).
Take a lock inside of `disk` and give it back there.

Heap access from Rust uses atomic loads and stores (`Relaxed` for plain fields, `Acquire`/`Release` or `SeqCst` for
volatile ones), because Java programs race.

## Execution

1. The interpreter runs every method. It is portable Rust, it decodes DEX in place, and it is the definition of correct.
2. Hot methods and loops are compiled by Cranelift on background threads. Compiled code never gives another result than
   the interpreter. Where Cranelift has no backend, the interpreter stays.
3. A method that was compiled gets its next calls as machine code. An activation that is in a loop goes on in machine code
   from the head of the loop. Nothing goes back from machine code to the interpreter, because compiled code only assumes
   what stays true. Guesses, such as the method that a call reaches, have a test and a slow way. A method that runs for
   long is compiled twice. The first code is made with little work. It counts, and it notes the classes of the objects at
   calls whose target depends on them. The second code has the likely targets as parts of it. How long the first code runs
   before depends on its size, because larger code takes the compiler longer. So the code of a start is compiled once.
   Calls that still reach the first code go on in the second.
4. The machine code of a process has a limit. Above it, the next collection of garbage frees all code in which no thread
   stands, and what is still hot is compiled again.
5. An object that the code makes and that never leaves it gets no memory: its fields are variables. A small loop has three
   copies: the first round, a main part without the checks that the first round has answered, and the original. The main part
   does two rounds at once.
6. Code of the platform is made ahead of time, into a file that all sessions map and none of them writes to. It belongs to
   one computer: its key has the processor, the program and the platform. `crates/bareapk-jit/src/platform.txt` lists the
   methods, and `cargo xtask profile` makes this list from the runs of many apps. The image of an app has such a file too,
   with the methods that its first session ran at least three times, and those that later ones had to compile. Methods
   that run often get the second code there, and all others the first code, because an app runs most of its methods only
   while it starts.
7. Before a method is compiled, the compiler looks up what its code names, as far as the class loader knows the classes
   already. Nothing is loaded for that. What stays unknown is looked up when the code gets there.

Machine code has no addresses. Classes, methods, strings and code have fixed offsets in the memory range of the runtime, and
functions of the runtime come from a table. So code made ahead of time and code made at run time are the same.

The interpreter and native methods have a record for each activation, in a list. Machine code writes nothing down when it
calls. Each function keeps a frame pointer, and a table tells the method and position of each return address. Where machine
code calls Rust code, a bridge leaves a record with the frame pointer. Stack traces, exception handlers and class-loader
lookups follow both. When a method became a part of its caller, the table tells which methods a position belongs to.

| Offsets in the memory range | Contents |
|---|---|
| from `0x0010_0000` | classes, methods, fields |
| from `0x1000_0000` | objects |
| from `0x3d00_0000` | tables that differ between sessions: loaders, files, code of native methods, counters, marks of the collector |
| from `0x4000_0000` | DEX files, mapped where that is possible, and the tables of their indexes |
| from `0xe000_0000` | machine code made ahead of time, then that of the process |
| from `0xf000_0000` | words in which machine code remembers something |

In a session with 32-bit guest code, files end at `0x8000_0000` and guests have the addresses from there to
`0xe000_0000`.

`bareapk_vm::compiled` has all that a compiler may know about the runtime: offsets, functions for rare cases, and what the
indexes in DEX code stand for.

### Debugger and traces

`bareapk_vm::debug` speaks the Java Debug Wire Protocol (JDWP). `adb` carries the connection. With the first breakpoint, step
or stop, all methods go back to the interpreter, whose registers others can read. Without a debugger all of this costs
nothing:

- A method with a breakpoint gets a copy of its code units, in which an opcode that no DEX file has stands for the
  instruction. The interpreter asks the debugger there and then does what the DEX file has. A step marks all instructions
  of a method in this way, and an activation has a flag that tells its end.
- Threads stop at the same places as for a collection. A thread that waits or runs native code counts as stopped, and it
  stops before it runs bytecode again.
- Machine code that was active before goes on until it returns. Its registers cannot be read.
- Methods that the debugger wants to call run on the thread that stands at an event.

A method trace of `android.os.Debug` with samples looks at all stacks again and again, also at those of machine code. A trace
with all calls uses the interpreter and has no native methods. The time of those belongs to their callers.

## Start image

The first two thousand classes are the same in each session, and so is most of what their static initializers do. A start
image has the memory of a runtime after that work: linked classes, resolved indexes, interned strings, `Class` objects and
the objects of the initializers. A session maps the file privately. Pages that it never writes are shared by all sessions
through the page cache.

- The parts have fixed places in the memory range and refer to each other by offsets, so nothing is relocated.
- What is written often lies elsewhere: marks of the collector, counters of calls, addresses of native code.
- An initializer runs ahead of time only if it calls natives with a mark (`ClassNatives::ahead`). The mark says that a native
  gives the same answer in each session. `ahead_if` looks at the arguments, for example at the name of a property or file.
- When an initializer calls another native, nothing of it may stay. The maker starts again without that class and without
  those that needed it, until no initializer does so. A session starts those classes when it needs them.
- `ahead_again` is for natives that make objects of the host, such as fonts. The image has a list of these calls. A session
  repeats them first and asks for the same numbers, so the Java fields are right. Calls for objects that the maker has freed
  are not in the list. These natives do as little as possible then: a pattern compiles when somebody uses it.
- Objects of the image are never freed. The collector follows their references as those of all others.
- `java.lang.System` runs its initializer again in each session, because it has the properties and the standard streams.
- Steps (`image/steps.rs`) follow after the initializers: calls that each session makes before the main method of its app,
  such as those of the first process of a phone. They obey the same rules. A session does the steps that its image does not
  have.
- The maker looks for numbers of host objects, open files, threads and locks among all objects, and makes no image if it
  finds one that a session could not have. A test makes two images with different settings and compares their bytes.

The files are in the folder `start` of the platform, one for each version of a program. The name comes from a digest of all
that the contents depend on: the platform's list of files, the program, the processor, the user, the environment, and the
natives with their marks. The file with machine code has the same name. `bareapk setup` makes the image.
Without one an app starts slower and works the same. After its first picture a process with low priority makes the image, also
if the app ends meanwhile. The maker writes under another name, reads the file again and renames it. The three newest
images stay, and older ones as long as a session uses them. The log and `info` of a session say if it has the image.
Apps with 32-bit code have an image of their own, which the first of them makes.

What sessions make out of the files of an app lies in one folder: unpacked DEX files and libraries, translations, images and
lists of pages. None of it depends on the data of a profile. So the sessions of all profiles share it (`framework/src/made.rs`),
and with it the pages in the memory of the computer. The program gives a place for all apps, `apps` in its data folder. The
folder of an app has a name from the paths, lengths and dates of its APKs. Checksums in an APK do not count, because another
app could copy them. Each session holds a lock on the folder. One that nobody used for 30 days is removed. Without such a
place the files are in `app` of the profile, and packages that `adb` puts beside the app always keep theirs in the profile.

Each writer in the folder gives a file its name when it is complete, because sessions of the same app start at the same time.

`AppBuilder::prepare` and `bareapk prepare APK` fill the folder before the first start of an app. They run the app
without a window and a network, each time in a new profile that is gone afterwards, until `next_start` in the information
about the session says that the next start has nothing that this one did not have.

An app gets an image too (`image/app.rs`). When the app has been quiet for a second
after its first picture, or after eight seconds, a session writes a plan: where its DEX files lie in the memory range, and
which classes, strings and methods it has used. A process with low priority links these classes in a runtime with the start
image, makes machine code for the methods, and writes the image. All its parts have
fixed places, also the `Class` objects and the strings, so the code can name them. The methods and what their code has seen
come from the compiler's notes of the session (`Keeper::notes_of_start`).

A session with an image writes a plan again when it needed many other classes. It also looks after ten seconds and after a
minute how much the compiler had to do. If a new file with that code pays for its work within 20 sessions, it writes a plan
(`Keeper::has_news`). So an app that uses the same code each time gets no other image after the second one.

The next session with the same files at the same places maps it. When the class loader of the app defines its first class, the
session looks if that loader finds the same classes as the maker: first in the platform, then in the files of the app. Then it
gets all classes at once. Else it links them one by one, as without an image.

- No class of the image has started, so nothing in it depends on what code of the app has done.
- A class that needs something without a fixed place stays out, for example one below a platform class that the start image
  does not have.
- A string that sessions have already before the app starts gets no fixed place. A literal exists only once in a session.
- Classes lie away from their methods and fields. A session writes to each class that it starts, and to few methods.

Each page of a mapped file costs the thread that needs it first a fault, and a start needs thousands of them: of the
images, the DEX files and the program. On Linux a session that has all images writes a list of the pages that it has
(`image/pages.rs`), and in the next start another thread brings these into the memory of the process. Pages that the
session wrote to get their private copy in the same way. The list also has a part for all apps, beside the start image.
The list names the start image, too. So a thread maps it, the DEX files of the platform and their machine code while the
session still opens the files of the app, and brings their pages (`image/ready.rs`). The runtime takes this memory when the
image is the one that it wants, and else maps its own.
Other systems do not tell which pages a process has. There the thread brings the images as a whole.

## Natives

A native method is a Rust function with typed arguments:

```rust
fn uptime_millis(env: &Env) -> i64 { env.vm().clock().uptime_millis() }

reg.class("android/os/SystemClock").method("uptimeMillis", "()J", uptime_millis);
```

- A function that can throw returns `Result<T, Thrown>`. `Thrown` is proof that an exception is pending on the thread.
- A native object behind a `long` field is a `Peer<T>`: registered, typed and checked. One that belongs to another native object
  ends with it (`Peer::owned`), because Java code never frees it.
- A native method that nobody has written throws `UnsatisfiedLinkError` with its full name, and is counted.
  `bareapk run --missing` prints the list.

## System services

There is no `system_server`. A service is a Rust type that implements the methods of an AIDL interface. At run time the
class linker makes a class `extends android.os.Binder implements <interface>` whose methods call the Rust type. Services
are looked up by name in `ServiceManager`. A method that nobody has written returns zero, false, null or an empty list
and is counted. Methods bind by name and check their arguments by type, so one implementation serves several API levels. What an
app gets from `ServiceManager` is a `BinderProxy` (`natives/os/front.rs`). Its `queryLocalInterface` gives the Rust object, so calls of
methods need no parcel. A call by number does, as `adb shell service call` makes it.

A call into a service is a function call on the thread of the caller. A service holds no lock while it calls guest code.
Objects are not copied on the way, as a phone does it with parcels. A service that keeps an object which the app can change
makes a copy first (`java::copy`).

`services/names.rs` lists all services by name. An entry with `plain` stands for something that this device does not have.
`services/fixed.rs` says what a phone without it answers, and all other calls are counted. A call that answers through a
callback must always do so, because the app waits seconds for it. The test app `answers` asks such questions.
`services/activity/stack.rs` decides which activity runs, and `services/window.rs` where windows are and who gets
touches and keys.

## Screens of the system

What belongs to the system of a phone and not to an app is an activity of the package `android` in `system/`: the file
picker, the list of apps for an intent, permissions, settings, contacts, the calendar, a clock, printing to a PDF file, updates
that the app brings itself, and the home screen. The home screen is the host for widgets (`services/widgets.rs`) and tiles
(`services/tiles.rs`), and it switches accessibility services on (`services/accessibility.rs`). `services/bound.rs`
holds services of the app that the system itself binds.

With the option `device` a phone has other apps (`phone/packages`), each of them an entry. `known.rs` has the apps of Android and of
the makers, `describe.rs` makes their manifests, and `file.rs` makes an APK with label, icon and signature when somebody opens it.
An app finds them through the package manager by the rules for package visibility (`visible.rs`), and there are no screens of the
package `android` for it. The system itself (`needs::as_system`) still asks only for what runs here and for its own screens.
`services/package/others.rs` connects both: whoever opens the clock of the phone gets the screen `Clock`, and for an app without
such a screen the event `needs` names it. `phone/features.rs` has the one list of features, and `services/off.rs` the services of
hardware that a phone names and that no computer has.

The sounds for calls, messages and alarms are computed when somebody asks for the first of them
(`services/provider/media/sounds.rs`). They are files in `/product/media/audio`, rows in the volume `internal` of
`MediaStore`, and the values of the settings that `RingtoneManager.getDefaultUri` names.

`MediaStore` compares its rows with the files when an app asks. The files count the changes that a session makes to the
shared storage (`Os::storage_changes`), so the app sees a new file at once. What other programs of the computer change is seen
after 1.5 seconds. While a file is pending, the app says what it is. After that only the file says it.

`ContactsContract` has an entry for each account that knows a person (`raw_contacts`). `services/provider/contacts/people.rs`
joins the entries that an app calls one person, and those of the same name in different accounts. The table `people` keeps
what a list and a search need, so both read one row for each person. The operations of `applyBatch` are one transaction
(`Store::change`): when one fails, none of them has happened.

The contacts, messages, calls and events of `device` are rows in the same tables (`services/provider/given.rs`). A table `given` in the
file of each provider says which row each entry has become. The list is compared with it when an app asks a provider for the first
time and at `set_device`. So rows of apps stay, and an app without these lists does none of this work.

The device never sleeps by itself. A tester can ask for it with `cmd deviceidle force-idle` (`services/idle.rs`). Alarms that
do not ask for it wait then until `cmd deviceidle unforce`.

The bars of a phone are off by default, and then their insets and sizes are 0. The option `system_bars` draws them over the
windows (`bars.rs`). Their buttons send the keys for back and home.

## Test apps

`tests/fixtures/apps` has small apps in Java. `cargo xtask app-fixtures` builds them with the Android SDK, and
`cargo test -p bareapk-framework --test apps` runs each one against its `expected.txt`: lines that a phone logs, requests
of a controller (`> `) and parts of the reply (`< `). An app with C code is built for each processor type, and runs with those
that the image has libraries for.

## Drawing

`android.graphics` natives record display lists (`bareapk-gfx`). The render thread of the session rasterizes damaged
tiles in parallel and hands frames to a `Surface` of the host: a window, a shared-memory buffer or an encoder. A window
has one buffer (`Sheet`), which is drawn in place under a lock. Threads for tiles end one second after the last frame.

- An app often records a whole view again for one new number. A frame compares both recordings (`gfx/src/canvas/difference.rs`)
  and draws only the places of the calls that differ.
- The screen (`framework/src/screen.rs`) gives the host the picture of a window directly when it hides all others. Otherwise
  `mix.rs` knows for each row what is opaque or empty, copies or leaves out these parts, and mixes the rest.
- A `SurfaceControl.Transaction` that belongs to a frame waits for the picture with its number, as in `BLASTBufferQueue`. The
  screen shows both together, so the hole of a `SurfaceView` moves with its surface.
- The host says when its screen refreshes (`bareapk/src/window/beat`). `Choreographer` calls and `eglSwapBuffers` returns up to
  4 ms after that (`framework/src/natives/view/beat.rs`). Hosts take the pictures of programs at the refresh, so one that is ready
  right then would be in time only now and then. `cargo xtask smooth` films a window and counts pictures that stay twice.

- Machine code can put layers on the screen by itself, with `ASurfaceControl` (`guest/layers.rs`, `natives/view/control.rs`). A
  transaction copies the part of the buffer that is seen, on the card if the buffer is there, and the app can draw into it again
  at once. The device does all work in the order of the calls, so the file of a fence says from its start that the work is done.
- An app can make displays of its own with `DisplayManager.createVirtualDisplay`, for a `Presentation` or for views of the
  platform inside of another toolkit. Their windows are in a list beside those of the screen (`services/window/apart.rs`)
  and get no input. `screen/wall.rs` puts them together for the surface that the app gave.

OpenGL ES 1.1 to 3.2 and EGL 1.5 are in `bareapk-gl`:

- One front end keeps the whole state, checks every call, and turns GLSL ES into modules of `naga`. It calls a back end
  (trait `Device`) only with work that makes sense.
- The back end `gpu` uses `wgpu`: Metal, Direct3D 12 or Vulkan. The back end `soft` runs on the processor. It turns a shader
  into steps for four pixels at once. An interpreter runs the steps, and Cranelift compiles them when a shader has much to
  do. Both give the same bits.
- Every app starts on `soft`, because the driver of a card needs more memory and time than the few pictures that most
  apps draw. When drawing needs more than half a processor for some seconds, or makes the pictures late, `auto` opens
  the card in a thread of its own. At the end of a frame it gives all pictures to the card, and buffers, programs and
  counters follow when a draw needs them. An app without a window comes back when it has rested for 30 s, because the
  driver keeps 100 MB or more. One that nobody sees, because its window is minimized or the home screen is in front of it,
  comes back after half a second, and its window shows pictures from memory again. On Windows a window that had pictures of
  a card shows no others, so there the app keeps the card. `BAREAPK_GL=vulkan`, `metal` or `dx12` starts on the card, for
  tests.
- A card can go away with all pictures: its driver starts again, it has no memory left, or somebody pulls it out. `auto` opens
  the next card at once, and after four such losses the processor draws until the app ends. The app hears of it as on a
  phone: `eglSwapBuffers` and `eglMakeCurrent` answer `EGL_CONTEXT_LOST` for the contexts from before, and it makes new ones.
- On macOS the driver keeps a pool for a program that gave the card work in the last second: about 245 MB on an M4 Max for
  draws, and 160 MB more for commands that copy. So a normal frame has no such command. On a card that shares its memory
  (`gpu/start.rs`), the processor writes vertices and uniforms into the buffers of the card (`gpu/stream.rs`), and a draw
  writes the picture into memory when there is no window (`gpu/view.rs`). `bareapk-gl/tests/memory.rs` has the limit.
- One shader has at most 27 buffers: uniform and storage blocks, counters, and images in which it counts. Metal takes 29, and
  two are for the back end. A program with more does not link, on each system. In a vertex shader the buffers with attributes
  count too. When too few places are left for them, they become three (`gpu/vertices.rs`).
- The depth and the stencil of a target have no memory on the card until a draw looks at them. Before that, a clear is only
  noted.
- `soft` keeps each sample of a pixel in a picture of its own, with a mark for each group of two by two pixels. Without the
  mark all samples there are the same, and only the first one is drawn. So the inside of a shape costs as much as without
  samples.
- Most draws of user interfaces put one color or one texture into upright shapes. `soft` draws them in whole rows without the
  shader (`soft/rows.rs`), also with four samples and a depth test, where only the edges need the long way.
- The syntax tree of a shader goes when a back end has made its program, and when eight newer programs were linked. The text
  brings it back when a card needs another variant or the app draws with it.
- `glsl/shelf.rs` keeps the variables and layouts of all shaders of an app in a file of its profile (`app/shaders`), without
  their code. An engine that gives all its shaders to the system at each start waits only the first time.
- While an app rests, `soft` packs its pictures and drops those that the app has given up. It also packs a picture that nobody
  has used for two seconds while the app draws others.
- No card shows a texture in all other formats of the same size, and none gives the old value of a texel back. So an image with
  another format is a copy (`context/stand_in.rs`), and an image in which a shader counts is a buffer
  (`context/compute.rs`). Borders that the card does not have are made in the shader (`glsl/lower/sample.rs`).
- The driver of a card is never called after the program has begun to end, because it gives up its state first
  (`bareapk-mem/src/exit.rs`).
- A shader can read the depth that its draw only tests, as the water of some engines does. Such a draw gets a pass with a
  depth that nobody changes (`gpu/work.rs`).
- A shader can read the picture that its draw changes, as some apps do without a wish for it. The card reads a copy from before the
  draw then (`Gpu::snapshot`).
- An image can have another format in the shader than its texture has, and the shader works on that of the texture then
  (`Options::images`). Large engines write one format into all shaders.
- `wgpu` has no geometry shaders, no tessellation, no wide lines and no command that keeps the outputs of vertices. For these
  draws the processor runs all shaders before the pixels, and the card gets triangles that are ready.
- The first row of a picture is the lowest one in every back end, as OpenGL has it. Each back end turns its pictures only
  where they leave it.
- Java methods (`crates/bareapk-framework/src/gl`) and functions of `libEGL.so` and `libGLESv*.so` lead to one table of
  functions, found by name at the first call. An app that never calls one has no device, no thread and no table.
- `names` has what the card says about itself: its texts, the version, the extensions and the limits. OpenGL, EGL, the properties, the
  services and the shell all ask it there. With the option `device` it is the card of a phone. `limits/table.rs` has each limit once,
  with the number that an app usually sees and the best one that both back ends can do. An app gets a context for version 3.2 in any
  case, and only the version that it reads is another one.
- `names/known.rs` lists the extensions that work. Those in `MORE` are shown only by a phone that has them, because engines go other ways
  with these names.
- A shader that reads the color of its pixel (`GL_EXT_shader_framebuffer_fetch`) gets a new text before the compiler sees it
  (`glsl/rewrite.rs`). It reads a copy of the target, which each draw needs.
- A texture that an app draws into with several samples has a second picture behind it (`context/samples.rs`). The first read of the
  texture puts the samples together.
- `eglSwapBuffers` gives a layer a picture that stays on the graphics card. The screen puts all layers together on the card,
  in the order of their windows. A window shows the result directly. Without a window it is read once, into the frame file.
  Everything else that asks a layer for pixels gets a copy, which is made when somebody asks.
- `eglSwapBuffers` waits like every producer (`Target::wait_for_buffer`): one picture is on the screen and one is in line.

`libvulkan.so` is the Vulkan of the computer, by `bareapk-vulkan`, for 64-bit apps:

- An app with 64-bit code has the same structures as the computer. So a call goes on with its arguments as they are, and the
  handles are those of the computer. The library of the computer opens at the first call.
- `functions.rs` names the functions that need more. Lists of extensions lack what shows pictures in the way of other systems
  or calls functions of the app. No function of the app for memory (`pAllocator`) reaches the computer. A queue has a lock,
  because the pictures of a swapchain use it too.
- The pictures of a swapchain are plain ones of the card. `vkQueuePresentKHR` starts a copy into memory that the processor
  sees, and a thread gives it to the window when the card has finished. So size, screenshots and layers work as for all
  other pictures.
- Only an app that cannot draw without it gets Vulkan: its manifest requires `android.hardware.vulkan`, or its libraries name
  Vulkan and no OpenGL ES. Engines with both ways take OpenGL ES then, which starts without the driver of the card. All other
  apps start without that driver too, also when they ask `PackageManager` for Vulkan.
- With `device`, the card says that it is the one of the phone (`names.rs`): its name, its numbers, its driver and its version of
  Vulkan, also in front of the bytes that an app keeps of its pipelines. Extensions that only cards of computers have are not in the
  list. Limits and features stay those of the computer, because an app uses what it finds there. The app sees one card, the strongest
  that the computer has. Otherwise it would take the first one, because all would have the same name.
- Cards of computers lack ETC2 and ASTC, which each phone has. `packed` gives them plain pictures, and unpacks the blocks when
  the app sends the commands that copy them.
- A Vulkan that runs on the processor is no card for apps, because `soft` is faster there. `BAREAPK_GL=vulkan` takes it, for
  tests. Without a card, and for 32-bit apps, engines read that there is none and go on with OpenGL ES.
- A process that ends gives back what it had of the card, after its last thread and before its memory goes (`Vulkan::end`). The app
  cannot do it any more, and the host and the other processes go on. A call that comes later ends at `gate`.
- macOS has no Vulkan of its own. `bareapk setup` gets the official MoltenVK of Khronos, with a fixed version and checksum
  (`crates/bareapk/src/vulkan.rs`), and only an app that opens Vulkan loads it.

A program in AGSL (`gfx/src/shader/runtime`) has five ways to run. Tests compare each one with the interpreter.

- The interpreter works on 64 pixels at a time and can run every program on every processor.
- After 4096 blocks of pixels a thread makes machine code with Cranelift for the steps between jumps, loops and children. The
  interpreter still goes from part to part. x86-64 and 64-bit Arm have this.
- A program that only adds up samples of one picture, as blurs of apps do, is traced once with its uniforms. The result is a
  list of distances and weights, and a loop over rows of the picture does the rest. Pixels near a border have lists of their
  own, and so has each row when a mask changes the blur from row to row. The lists stay until the uniforms change or the
  session rests.
- A program that only moves or scales a picture is drawn as that picture.
- The last program of an image filter gives its colors directly to the frame. A program that reads its input only at its own
  pixel gets it without a picture between them.

## Sound

`AudioTrack`, players of files, `libaaudio` and `libOpenSLES` all give their sound to one mixer (`media/src/mixer`). Its thread
runs while something plays. Without a loudspeaker the time runs on in the same way, and also while a sound server does not answer
(`mixer/speaker.rs`).

A late thread is a gap that everybody hears, so sound waits at two places, and each one keeps more when a thread was late:

- Between the app and the mixer: beside its own buffer, an app may give 20 to 80 ms more while its track plays. The app does not
  see this room, because `getBufferSizeInFrames` and the like tell only of its buffer.
  A player of `libOpenSLES` hears that a buffer is done only after 30 ms, or after half of that buffer, also when all of it has
  found room at once. Some apps do not expect it before.
- Between the mixer and the loudspeaker: 20 to 80 ms in a queue without locks (`device/queue.rs`) on macOS and Windows, where the
  system asks for the sound on a thread that must never wait. On Linux the sound server keeps 40 ms.

A silence after which the sound goes on within 200 ms is a gap. `Stats::sound_gaps` counts them, and the first one has a line in
the log of the app.

The threads on this way run before others of the computer (`bareapk-os/src/priority`): the one of the loudspeaker, those that call
the app for `libaaudio` and `libOpenSLES`, and each thread of the app that takes `THREAD_PRIORITY_AUDIO`. That is a class of
service on macOS, the scheduler for multimedia on Windows, and a nice value on Linux, for which the service `rtkit` is asked when
the program has no right to it. The host does not hear of other priorities.

A session that nobody hears asks for nothing of this.

What an app hears about the loudspeaker is apart from all of this. `natives/media/outlets.rs` has the loudspeakers and microphones of
the phone, its rate and the way of the sound, and every interface asks there. The mixer never does: it works at the rate of the
computer, and a stream of `libaaudio` keeps at least two turns of our mixer, also on a phone whose own turns are shorter. When a headset
comes or goes, the streams of `libaaudio` end with `AAUDIO_ERROR_DISCONNECTED`, as on a phone.

`natives/media/codec_list` makes `MediaCodecList` from what works here (`engines.rs`) and the names of the phone. The first type of a
codec that an engine can do decides which engine it is.

No thread on this way holds a lock while it reads memory of the app, which may be packed. A collection stops only threads with Java
code. It has the priority of sound for that time, and the room beside the buffer covers the rest.

`cargo xtask sound` counts the gaps in four tones at a sink of PipeWire that nobody hears. The app is `tests/fixtures/apps/steady`,
which collects garbage all the time.

## Web pages

`android.webkit` has its classes at run time (`framework/src/web`), and its pages come from `bareapk-web`. That crate knows
nothing about the runtime: an embedder implements `Client` and gets a `Page`.

- Each page begins in the small engine (`bareapk-web/src/small`). It reads HTML and CSS and draws with display lists, so a
  help page costs about as much as any other view. It writes down everything that it would not show as a browser does
  (`doubts`). One doubt, a script, or something from the network gives the page to the browser, which keeps it from then on.
- The browser is Chrome, Chromium, Edge or Brave of the host. A computer without one gets Chrome for Testing from `setup`
  (`bareapk/src/browser.rs`): the version, the size and the SHA-256 of each system are in the source, and a release takes the
  newest version. It is a spare (`SessionOptions::browser`), so an installed browser always comes first. A session keeps a
  lock on it, and a later setup removes only versions that nobody holds. On a Linux that gives the rights for a sandbox only
  to installed programs, `setup` gets none, because BareAPK never starts a browser without its sandbox for a normal user.
- Tools such as Appium look into pages as on a phone (`browser/devtools.rs`): HTTP for the list of pages, then the DevTools
  protocol over a WebSocket. A tool gets sessions of its own, reaches only pages of this app, and no order for the whole
  browser. A request that names an origin is refused, because a page in the browser of a person can reach a forwarded port.
  An app opens this with `setWebContentsDebuggingEnabled(true)` or by being debuggable. Then each page goes to the browser.
- An app that needs a browser on a computer without one sends `Event::Needs` once. The page is shown as well as possible.
- The browser gets its orders through a pipe, so there is no port. It has
  no window and its own folder in the profile (`web/browser`). It starts with the first page that needs it and ends 10
  seconds after the last one.
- A page that nobody sees must know it, or a game goes on behind the home screen. Each page is in a window of the browser, and we
  close that window when Android would hide the page (`browser/page/sight.rs`). `framework/web/screen.rs` has the rules of
  Android: a page is hidden when its view or its window is, and a view in no window is not hidden.
- An app that is paused takes its browser with it: the system stops all its processes (`browser/still.rs`). Work that waits for an
  answer of the browser is done first.
- In full screen the page belongs to the view that the app gets with `onShowCustomView`. Apps hide the web view then.
- Only a person gives a page the right to open a window, a file or the whole screen. Scripts of the app do not, as on a phone.
- Nobody hears of the end of an app before its browser has ended with all its processes, because they write into the profile.
  `Host::end` asks it to close, and after 2 seconds it kills the group of its processes, on Windows their job. A session that is
  killed cannot do that. Then the controller does it with the number in `web/browser.pid` (`browser/process.rs`).
- The browser must ask nobody by itself. Arguments that turn off updates and accounts are not enough, so the addresses for
  both lead to a closed port, and the relay refuses the servers of the makers of browsers unless a page has asked for them
  (`browser/makers.rs`). The tests `a_browser_asks_nobody_by_itself` and `no_browser_asks_its_maker` have a proxy that hears
  everything.
- Files of the app never reach the browser by their path. Every request of a page comes to the embedder first, which
  answers `file:`, `content:` and what `shouldInterceptRequest` wants. A `file:` request that nobody answers fails.
- A script that calls an object of the app stops at a `debugger` statement until the answer is there. This works in every
  frame and changes nothing about the rules of the page. In that time the browser throws input away, and it would run other
  scripts in the middle of the one that waits. So input, scripts and messages of the app wait in `browser/input.rs`.
- A link to another program (`mailto:`, `intent:`, a scheme of the app) must never reach the browser. It would start that
  program, or open a question that nobody can see and take no touch for the page any more. The injected scripts stop such
  an address and give it to the embedder. A page without an origin has no event for that. So a document from `loadData`
  gets an address that only the browser knows (`browser/memory.rs`), and the app hears the usual one. Frames without an
  origin remain: for `mailto:`, `tel:` and others like them, the settings of the browser name an address of ours in place of
  a program, but Chrome and Edge ignore that on macOS and Windows.
- A cursor that blinks is no movement of a page (`browser/blink.rs`). It changes one bar that is at most 2 units of the page
  wide. While a tool waits until the app rests, the app does not draw it. Without this, a busy computer finds no rest.
- A browser can end by itself, most often because its graphics do not come up on a busy computer. If the page that the app
  ordered is not there yet, the next browser gets the order once more and draws on the processor (`browser/second.rs`). Forms
  are not sent again. The end of a browser with a page that is there goes to `onRenderProcessGone`, as on a phone.
- `content:` is such an address for the browser too. A document from a provider has an address below `file:///.content/`
  there, and `browser/content.rs` changes it in both directions.
- Cookies belong to a jar in the profile (`web/cookies.json`). The browser gets them when it starts and gives them back.
- An app must never wait for a browser that it may not need. So the version in the user agent comes from the list of installed
  packages, from folder names, or from the last start (`web/browser.version`), never from a start of the program.
- A page must not find the computer. Most of it is an argument of the browser or an order to it, so the browser answers by itself:
  languages, time zone, screen, sensors, the objects that a web view has. `browser/phone.js` answers for the rest (battery, memory,
  card, names of devices). A worker does not hear the orders of its page, so each one waits until it has its own
  (`browser/phone.rs`). Language and time zone belong to the process of all pages and go with the page that has set them, so the
  others set them again.
- A finger that rests is first a long click of the view. If the app does not use it, the word below is selected, and the
  bar of the platform (`ActionMode`) offers to copy and share it. A page that handles the touch itself gets all of it.
- A browser takes its proxy at the start and keeps it, but the network of a device changes. So its proxy is always a relay in this
  process (`browser/relay.rs`), on a port of the host's loopback that wants a password. The relay connects to servers directly or
  through the proxy of the device (`browser/way.rs`), and a change of the network cuts all connections of the old way before the
  controller hears that it is done. The arguments of the browser close the ways around the relay: UDP, its own names, connections in
  advance. It hears no reason for a failure from a proxy, so the relay remembers it for `onReceivedError`.
- Ports of `localhost` are inside of the session, so the browser of the host cannot see them. The relay connects to them through
  `framework/src/web/ports.rs`.
- The sockets of the app follow the same rule in `bareapk-os` (`net/change.rs`): `set_network_policy` waits for what is leaving the
  session at that moment, and then ends every connection to the outside.
- The browser sends pictures of a page that moves by itself. Such a picture is only a hint: its time says when it was sent, it can show
  less than that, and a busy browser leaves some out. The answer to a question for a picture is certain, because the page is drawn for
  it. So a screenshot after the view tree waits for an answer, no older picture replaces one, and a still page is asked until an
  answer confirms what shows (`browser/flow.rs`, `browser/late.rs`).
- An animation that nobody sees makes the browser send equal pictures. After half a second of them the page rests: the browser sends
  ten small ones in a second, and as long as their bytes are the same, nobody unpacks them (`browser/rest.rs`,
  `browser/page/watch.rs`).
- Requests of service workers have no page. They come through a function of the host (`Host::set_service_load`), and
  `ServiceWorkerClient` answers them.
- Without a browser, the small engine shows every page as well as it can and says so in the log.

`crates/bareapk-web/tests/compare.rs` compares the places of all elements in both engines. It runs on Linux, where a browser
can use the fonts of the platform.

## The Linux that guests see

`libcore.io.Linux`, `android.os.MessageQueue` and the system calls of guest machine code all end in `bareapk-os`. One
descriptor table, one mount table and one set of rules serve them, so a file that Java opens can be read by a library.

- Guest paths are mapped, never passed on: `/data/data/<package>` is in the profile, `/system` is the image. A guest
  cannot name a host path that is not mapped. Windows and macOS file systems lack parts of what guests expect (case,
  symbolic links, permission bits, names with `:`), and this crate hides that.
- The shared storage finds a file also by a name in another case, as on a phone. A Linux disk does not, so `case.rs` looks for
  the name in its folder.
- `/data/local/tmp` is the folder `shell` of the profile, so what `adb push` puts there is still there when the app starts again.
- Errors are Linux `errno` numbers on every host.
- Waiting calls (`epoll_wait`, `futex`, `poll`) work with every kind of descriptor on every host.
- `FileDescriptor.sync` returns when the contents are on the disk. For the journal of the file system it waits a tenth of a
  second at most, and that wait goes on behind the app (`behind.rs`). The main thread of an app waits there for its settings, and
  Linux writes what other programs have changed first, which can take many seconds. Databases wait to the end.

## Guest machine code

Guest libraries run in the address space of the session. The bionic of the image is loaded as it is, and its system calls
arrive in `bareapk-os`.

| Guest ABI | on x86-64 hosts | on arm64 hosts | elsewhere |
|---|---|---|---|
| `arm64-v8a` | translated | copied | interpreted |
| `x86_64` | direct on Linux, translated on macOS and Windows | translated | interpreted |
| `armeabi-v7a` | translated | translated | interpreted |

The platform image has the libraries of one ABI at first, and `bareapk setup --abi` adds those of another one. The session
offers the ABIs that the image has, best first, and an app gets the first one that it has code for. An app without machine
code starts no guest. The interpreter for a guest ABI is complete and portable. Translated and copied code must give the
same result, and tests compare them with single instructions and random programs.

- A block runs in the interpreter first. After 20 runs it is translated together with the blocks that it jumps to. All
  threads share the translations.
- On x86-64 hosts, eight registers of the guest stay in the same registers of the host everywhere, and the code behind a
  call belongs to the piece of code with the call. A call of the guest is a call of the host too, so the processor can
  predict where a return goes.
- The translator works on every x86-64 processor with SSE4.2, and uses shorter forms on those with AVX2, BMI2, FMA and F16C.
  In the emulation of x86-64 on Macs with Apple processors, the interpreter does the work.
- x86-64 gives another NaN than arm64 for a calculation such as zero divided by zero. So that stops translated code with a
  signal, and the interpreter does it. After 32 signals the instruction is translated once more, in a form that calls the
  interpreter without a signal (`code/invalid.rs`).
- On x86-64 hosts, the translations of the libraries of the platform and of the app stay in `code` of the folder of its made files. The
  next start of the app takes them from there. A file belongs to one build of BareAPK, one kind of processor and one
  library, by its size, its time and samples of its contents. What another start has translated is added. A file that is
  damaged, or belongs to something else, counts as missing. Code that the app has made itself is not kept.
  On Linux, a session that has written its files uses them at once, as soon as no thread is in guest code for a moment. Its
  own translations and the facts about them go away then, which are a large part of the memory at the first start.
- arm64 hosts run copies of guest code. Only the instructions that cannot run in the host process are changed: system
  calls, addresses relative to the program counter, and uses of the thread register, `x18` and the stack pointer. The
  memory of the guest stays as the app has it.
- Android's own linker and C library are guest code. They know namespaces, symbol versions, packed relocations and
  thread-local storage exactly as apps expect them, and `dlopen` maps a library out of the APK.
- `libandroid.so`, `libEGL.so` and other libraries that need more of a phone than the image has are made when a program opens
  them. They have the names of the originals, and their functions are Rust code or are reported as missing. Large libraries
  find a function by its name when it is first called (`HostLibrary::rest`).
- A guest address is an address of the host process, and a guest thread is a thread of the host. A wrong access becomes a
  signal for the guest, so crash handlers of apps work.
- A signal handler runs on its own thread at the next jump of guest code, or in the middle of a system call. When the thread is in Java
  code or in a function of the host that waits, another thread of the host runs the handler with its stack and registers
  (`deputy.rs`). The thread waits for that before it goes back to guest code. Collectors that stop all threads with signals
  need this, such as those of Mono and Unity.
- A thread that waits for more than two seconds gives up what it can make again: its decoded code, the free objects of its cache and
  its unused stack. It does so once, until it has run code of the app again (`Task::set_spare`).

### Programs beside the app

An app can start programs: with `ProcessBuilder`, with commands of the shell, or in C with `fork` and `execve`. Each one is a
Linux process of its own inside of the host process (`bareapk-os/src/child.rs`, `bareapk-native/src/program.rs`).

- It has a kernel, a memory map and threads of its own, and shares the files, the network and the properties with the app.
  When it has ended, its memory goes back, and its parent gets the code from `wait4`.
- The shell and its commands are no machine code. `/system/bin/sh` and the others run as threads of the host, also when a
  program of the app starts them.
- When a program forks, such as a shell, the child is a second process with a thread of its own (`fork/copy.rs`). Guest
  addresses are host addresses, so parent and child have their memory at the same places, and they take turns
  (`bareapk-os/src/mem/turns.rs`). One process has the memory until all its threads wait in the kernel, or for about 10 ms when
  another one wants it. A page that somebody else could change is kept in an image of its process until the next turn
  (`mem/copies.rs`). What only one process has, what is only read, and shared memory are never copied.
- The app itself has Java threads that use the memory at all times, so it cannot take turns. The thread of the app that calls
  `fork` becomes the child until the child starts a program or ends, and what the child wrote on the stack is taken back
  (`fork.rs`). So `fork` with `execve` works, and a child of the app that goes on for more than 10 seconds without a program
  is ended. The log names it. `vfork` works in this way for all, and so does `fork` of a program with more than 256 MB of
  memory that it can change.
- Each process belongs to a group and a session (`bareapk-os/src/groups.rs`). The processes of an app are in the group of their
  parent, as on a phone, and a signal can go to a whole group.
- An app that shows a terminal opens `/dev/ptmx` and gets the side of the screen. The shell in it has `/dev/pts/N`
  (`bareapk-os/src/tty`). The work on lines is code without the kernel (`line.rs`). Control and C goes to the group in front of the
  terminal, a new size too, and when the screen goes, the first process of the session hears it.
- In a terminal of the device, the shell sets the keys to come one by one while a person changes a line, and gives the terminal
  back for each command. A command of the host has no group of its own: Control and C reaches the shell, and the shell ends that line.
- Control and Z stops a program with machine code: each of its threads waits at its next jump, and a call that waits begins again
  afterwards. The shell hears it from `wait4` and can let the program go on (`bareapk-native/src/stop.rs`, `bareapk-os/src/stops.rs`). A
  program behind the one that has the keys stops when it reads them. Commands of the host and the app itself do not stop.
- A program has the libraries of the image, and no Java. Of the libraries that the host makes for the app, it has the parts of
  `libandroid.so` that need no Java: loopers, frames, shared memory, buffers and fonts. The others only report the call.

### Other processors than arm64

There is one set of engines, and it runs instructions of arm64. For 32-bit Arm and x86-64, a front end (`front`, `a32`,
`x86` in `bareapk-native`) reads the code of the guest and expands each instruction into some of arm64 that do the same.
What arm64 cannot say, such as a condition for some instructions or a call of the kernel, is a step of its own. Interpreter,
translator and copier work on the expanded code, so a new guest ABI needs a front end and nothing else.

- Programs for x86-64 know only 47 bits of an address. So all memory of such a guest lies below that, also on Linux on arm64,
  which gives higher addresses.
- The registers of the guest have fixed registers of arm64. The rest of those holds what the code needs beside them.
- The front end follows the flags through a whole run of code, and computes only those that somebody reads.
- x86-64 keeps the order of loads and of stores for other threads, and arm64 does not. So on arm64 hosts, loads and stores
  of x86-64 guests outside of the stack are those with an order. An access that crosses a border which these must not cross
  gets barriers from then on.
- A test on Linux runs each x86-64 instruction on the processor and in expanded form, and compares registers, flags and
  memory. The expected results for 32-bit Arm come from `qemu-arm`.

### x86-64 code on x86-64 Linux

The code of the app runs where it lies, without any change. The kernel hands a system call of guest code back as a signal
(Syscall User Dispatch), and `bareapk-os` answers it. A signal takes longer than most calls, so the C library of Android and
the linker are exceptions: their files have a call of the host in the place of each system call, and the guest sees no other
files (`x86/direct/calls.rs`). The thread register of the guest is the `fs` register while guest code runs. The way in and out of guest code changes it, and so does the handler of signals. Kernels before 5.11 lack this,
and processors without AVX and `FSGSBASE` do too. There the code is translated.

### Guests with 32-bit addresses

A guest of 32-bit Arm lives in a window of 4 GB of the address space. The window starts at a multiple of its size, so the
lower half of an address of the process is the address that the guest knows. The heap of the Java runtime has the lowest and
the highest part of the same window. So the elements of an array lie where guest code can reach them, and JNI gives their
address without a copy.

- Memory of the session that a guest wants to read comes from `Process::lend`, which puts it into the window when that is
  necessary. Pixels of bitmaps and buffers are copied there while the guest has them locked.
- A host function writes addresses with `Thread::write_address`, and reads arguments of 64 bits in their order with
  `Thread::arguments`, because they take two registers.
- The newest 32-bit C library for Arm that Google gives away is that of Android 7. It has no namespaces for libraries, so
  the libraries of the app are found through `LD_LIBRARY_PATH`.
- One process can have one session with a Java runtime and a 32-bit guest at a time.

## Window

`crates/bareapk/src/window` shows a session in a window of the host. The main thread of the process belongs to the window,
because macOS wants it so, and the app runs on other threads. The two sides never wait for each other:

- Input becomes requests of `bareapk-control` in a queue (`orders.rs`), which a thread of its own gives to the engine. New
  values replace old ones that still wait.
- The thread that has drawn a picture also puts it into the window (`show`), with the part that has changed. macOS shows a
  piece of memory that both sides share. Windows gets rows of pixels and Wayland a shared buffer. An X
  server gets pages in its own memory, which the extension `Present` shows at a refresh, so no picture is torn.
- After 2 s without a new picture the window gives up the memory that only makes the next picture faster.

The screen of the app has the size of the window in pixels of the host, and the density that belongs to the scale of the
host. The app starts when the window knows both (`EngineHost::window`), because a change after that can make its activity again.
Later changes come as the request `fit_window`. A game whose activity would be made again for another density keeps the old one
(`services/activity/stack/density.rs`). Then its screen gets fewer or more pixels, and the window scales the picture (`view.rs`).

An app on a phone (`device.screen`) keeps the pixels of that phone in each window. `gfx/src/scale.rs` turns its picture into that of
the window: a cubic curve over all pixels below each new one, so that thin lines stay and edges stay clear. The graphics card does
the same in two draws (`gl/src/gpu/compose.rs`), and a test compares both. What the phone says about its screen reaches the app
here:

- `framework/src/device.rs` computes bars, the hole for the camera and the free area for each way to hold the phone. The window
  and display services make the objects of Android from that, and `dumpsys` its text.
- Apps read the sizes of the bars by name from the resources of the platform. `natives/content/of_screen.rs` puts in those of the
  phone.
- The app sees the rate of the phone. Its pictures come at a whole part of the rate that the computer has, the one that is nearest
  (`every_near`), so each of them stays for the same time. On a phone with several rates a window can ask for one
  (`services/window/rate.rs`).

A page that the app opens in the browser of the host ends with a link to the app, as in all ways to sign in. `bareapk/src/links`
brings it back. The session puts the schemes of the app into the list of the system, which then starts `bareapk open LINK`. That
program finds the session by its ticket in the data folder: a port on 127.0.0.1 and a secret, with a lock of the system that
says that the session still runs. Linux has a `.desktop` file for this and Windows a key in the registry. macOS wants a
bundle, so the session makes one with a copy of the program. Until the link comes or a person uses the app, its activity rests
(`services/activity/stack/away.rs`).

`EngineHost::beat` tells the frame clock of the app when the screen of the host shows its next picture.

`bareapk run` has no controller, so the session runs in the process of the command (`session::run_here`).

`tests/desk` looks at the windows of other programs and uses the mouse and the keyboard. The test `window` does so with a
built-in app, and `cargo xtask window` with an APK. On Linux they start servers that nobody sees: `Xvfb` with and without
`openbox`, and `sway`, whose pictures come from `grim`. On Windows and macOS they use the desktop, so they only run where
`CI` is set. What a computer does not have is skipped with a message.

## Sensors and cameras

`framework/src/sensors.rs` has the sensors of the phone and one thread that reads them for Java code, machine code and web pages.
`sensors/kinds.rs` has what Android says about each type. A phone that nobody moves says its values at rest. They come again and
again only from a sensor with `noise`, so an app on a phone that lies still can rest.

`framework/src/camera` has the cameras, which Java code opens by the new interface (`services/camera.rs`, `camera/device.rs`) or the old
one (`natives/camera/old.rs`). Each open camera has a thread that takes 30 pictures per second at most.

- `of_phone.rs` makes `CameraCharacteristics` from the option `device.cameras`. Machine code has the same cameras and values
  (`guest/camera`), and the same order of pictures (`work.rs`).
- `view.rs` has what a camera sees: a picture, a film (`film.rs`) or a room that we draw. It lies there upright, and each surface
  gets it turned as a sensor of this orientation would see it. Apps that turn their preview wrong on a phone do so here too.
- A camera looks at the option before each picture, so a new `view` reaches an app that has it open.

## Sessions and control

`bareapk` as a library starts each session as a child process (`bareapk session`). A crash in guest machine code ends one
session and nothing else. Control messages (`bareapk-control`) go through the standard input and output of the child, so
there is no port, no path and no permission to manage, and a session ends when its controller ends. Only `adb` needs a
port. The session opens it when the options ask for one, on 127.0.0.1, for the `adb` keys of the current user. Screens
travel through mapped memory with a sequence counter. On Linux it belongs to no file of a disk, because a write to such a file
waits while the disk is busy, and the app would stand still meanwhile. The session puts its layers together and writes pixels
only while somebody looks.

`bareapk-framework` implements the trait `Engine`: it answers requests and calls an `EngineHost` with events and frames.
The session process connects that to a window, to the control channel, or to both. The Rust API, the C ABI, the language
bindings, the HTTP API, the MCP server and the adb server all send the same requests.

When an app ends its process while an activity of another one waits, and when `pm install` or the app itself brings a new version,
`engine/again.rs` stops the threads of the old runtime and starts a new one in the same session. The controller, the
shell and `adb` stay connected. `Vm::end_threads` ends the old runtime: every wait returns, and an exception that no handler
gets takes each thread out of its methods. With the last thread the memory of the old runtime is free.

`adb install` can put other packages beside the app (`beside.rs`). They have folders of their own in the profile, processes of their
own, and the user of the app. `am instrument` starts the process again for the tests of the app (`instrument.rs`).
`services/automation.rs` is the `UiAutomation` of tests: it sees the windows as an accessibility service does, sends events and takes
pictures.

Tests whose target is their own package are a tool, such as the servers of Appium and Maestro. A tool gets a process beside the app,
and its `UiAutomation` is in the first process, which has the windows. `am force-stop` and a crash end the processes of a package
and leave the tool alone. `engine/stop.rs` gives the app no word before it, as a phone does. When the app was in the first process,
that one goes on as the system, and the next start of the app is a process beside it. The kernel then closes the files and ports of
the app there (`Os::close_files_of_app`), whose numbers stay taken until an object of the app has closed them, too. An app without a
tool has no second process for this.

With 32-bit code there can be only one runtime. There a tool comes into the process of the app, `activity/loading.rs` makes the
`Application` of each further package, and a stop ends the activities step by step.

Another package, a tool, and a service, an activity or a receiver with its own `android:process` get a second runtime in the same
process of the host (`processes.rs`), with static fields, threads, a number and a heap of its own:

- Its kernel comes from that of the first process, so both have the same files, pipes and network. For both, the parent is the same
  as on a phone, and neither waits for the other.
- `Session` is one process of the app, and `Shared` is what all have together: the app, the device, the log and the host.
- No reference may cross. What one asks of the activity manager of another is an `Errand` with a parcel: start, stop, bind or unbind a
  service. A start or a binding begins a process that does not run.
- Calls between them go through Binder. The kernel has the handles, the queues and the news of a death (`bareapk-os/src/binder`), and
  `natives/os/remote.rs` has the `BinderProxy` of each object that lives elsewhere, and the threads that answer, `Binder:<pid>_<n>`.
- What a service keeps in the profile is there once for all processes, because each change writes the whole file. It is in
  `Shared::state` (taken and picked addresses, modes of operations, settings, keys, the PIN, data usage), which has no object of a
  runtime in it, or in a service of the first process. After a change of operations or settings the process tells the others
  (`Processes::tell`), and each one tells those of its own who watch.
- There is one stack of activities, one list of windows and one screen. The first process has them, and a second one asks it for the
  services in `OF_THE_FIRST` (`services/mod.rs`). `activity/stack/others.rs` sends the steps of an activity to the process that has it. Surfaces
  and the way of input go over as objects of the program, because both runtimes are in it. `engine/fronts.rs` finds the process that
  has a window, for the view tree and for text.
- All processes draw with one device of OpenGL (`gl/mod.rs`, `Common`), because a picture of one device is of no use in another. A
  `HardwareBuffer` goes over in a parcel, and an `AHardwareBuffer` also through a socket, as a file that holds it
  (`Os::open_thing`). Both sides then have the same memory and the same picture.
- Two processes have the same shared memory at different addresses. So a futex in the shared mapping of a file is known by its place
  in the file (`bareapk-os/src/futex.rs`).
- The screens of the system, such as the settings and the home screen, are in the process `com.bareapk.home` when the app is not in the
  first one. A phone with a name has that of its maker there (`phone::home_process`). What they show and change belongs to the services, so their Rust code goes there with `services::at_first`.
- What an app has only once is in `OF_THE_FIRST` too, such as accounts, alarms, jobs, notifications and media sessions. Each process
  has an activity manager of its own, because that one starts the process. It hands on the methods in `HANDED_ON`: the first process has
  all receivers, the order of the broadcasts and the pending intents. A receiver of the manifest runs in the process that it names
  (`activity/broadcasts/others.rs`).
- An isolated service has a process for itself, and one more for each name of `bindIsolatedService`. With
  `BIND_SHARED_ISOLATED_PROCESS`, all services with the same name have one process. Such a process ends with its last service
  (`processes/isolated.rs`).
- A call that a service makes for the system has a bit in its flags, so the app in the other process sees the system as its caller.
- An interface of another process is a new object in each call. Its binder stays the same, so lists compare `asBinder()`
  (`services/given.rs`). A listener leaves its list when its process ends.
- A crash, `killProcess` or a signal ends only the process that it hits. An activity that has stopped and saved its state stays in the
  list, and is made again in the next process when a person comes back to it. The others go, and the one below hears that its result was
  canceled. Each process has a number of its own (`Processes::ask` gives it), because the next one has the same name.
- The first process has the services for all. When it ends or crashes while an activity of another process is open, its runtime stays
  for them (`Processes::outlives`): the threads, windows, services and binders of the app end, and its main thread does only work of the
  system (`Looper::serve`). A part that needs this process again gets a new one beside the others, with the same name. When nothing
  else of the app runs, the whole runtime is replaced, and the session goes on with the activities that were left
  (`Stack::makes_way`). Without a tool and without an activity of another process, the end of the first one is the end of the session.
- Services of an app with one process extend `Binder` alone, because the class of the platform that unpacks calls costs time at the
  start. When a tool comes later, `that_unpacks` (`services/mod.rs`) makes an object of that class for each service that it calls.
- The pages of a process have a folder for themselves, with a browser and cookies of their own (`web/place.rs`). As on a phone, a second
  process gets one only after `WebView.setDataDirectorySuffix`, and without it a web view throws.
- While the session is paused, the threads of all processes stand still.
- The host knows only the memory of the whole program. What belongs to one process are its Java objects and its own mappings, and the
  rest counts for all in equal parts (`bareapk-os/src/share.rs`). `/proc`, `ps`, `dumpsys meminfo` and `Debug.getMemoryInfo` use this.
- `app_process` runs the `main` of a class in such a runtime too (`tool.rs`), without an application and an activity thread. It is a
  child of the first process with the user, the files and the folder of the shell, and asks the services in `OF_THE_FIRST`. It gets its
  classes from `CLASSPATH`.
- Each process makes the providers that name it, at its start, and publishes them. The first one lets others wait for a provider whose
  process is still beginning (`activity/providers.rs`). The providers of the device, such as media and contacts, answer from the first
  process, and the settings from each.
- Rotation, size, theme and language go to the main thread of each process, and after that to the activities there.
- An app with 32-bit machine code and a web page have one runtime, and all parts of the app run in it.

When the main thread of an app does not answer a request for ten seconds, the log of the app gets the stacks of all its threads.

`timeline.rs` measures each part of a start, in every session. `bareapk run --timing` prints the parts. `steps.rs` has what a phone
does in its zygote, and what a start image can bring along.

A person and a program can do the same things to an app: touch, type, read the view tree, take pictures. Nothing is
limited to debuggable apps.

## In a browser

`bareapk-wasm` is the engine as one program for the target `wasm32-wasip1-threads`. In the code this system is
`cfg(target_os = "wasi")`, a third one beside Unix and Windows. Each layer that talks to the host has one file for it, and all
other code does not know it. What a page cannot have is a feature of the crate that needs it, on by default: guest machine
code, the compiler, the browser for web pages, sockets. `crates/bareapk-framework/src/without` has what takes their place.

- The page is the host (`site/src/demo/host`). It gives threads as workers, files, the clock and a queue of messages, which are
  those of a session process. Node runs the same host for tests and for the build of the page.
- There is one linear memory, and nothing in it is reserved or protected. The memory range of the runtime begins at address 0, so
  the number of an object is its address. The first 16 MB belong to the program itself. The program takes the range before it does
  anything else (`prepare_memory`), and the allocator gets what lies behind it. `mem/web/layout.rs` has the places.
- WebAssembly keeps local variables where nobody can read them, also not the collector. So the last step of a build is
  `cargo xtask web-roots`: before each call that can lead to a collection, a function writes its numbers to the stack in linear
  memory. A program without this step loses objects.
- A panic cannot unwind there. `bareapk_mem::attempt` asks the page to call a function, and the page catches the trap.
- The browser does not say how much stack is left. A thread counts how deep native methods and Java code have called each
  other, and throws `StackOverflowError` at a fixed number.
- Files are in memory (`bareapk-os/src/own_files`). The names of the downloaded ones are there from the start. A file can be marked as
  one for later. The first thread that reads it waits until the page has it.
- `bareapk_dex::parts` takes the code of methods that hardly any app calls out of the DEX files of the platform. Zeros take its
  place, so all offsets stay and cost nothing when the file is compressed. `X.dex.parts` has that code in files for later. A method
  without instructions fetches its code when it runs for the first time. `Vm::used_methods` gives the list of what a session has
  called.
- The start image has structures with addresses of 32 bits, so the web program makes it itself, in Node, with the command `image`.
  Its key has a digest of the program, which the host gives in `BAREAPK_PROGRAM`.
- Pictures go to the page through three buffers and a block of words at a fixed address (`bareapk-wasm/src/screen.rs`). Neither
  side waits for the other.
