//! The natives that static initializers may call while a start image is made, see [`ahead`](crate::ClassNatives::ahead).

use crate::object::Ref;
use crate::{Env, Registry};

// Some natives here open files or make objects of the host. Only the maker can use those, and it looks for numbers of them in
// the image before it writes it.

/// Classes whose natives work on Java objects only and depend on nothing else.
const ALL: &[&str] = &[
    "java/lang/AbstractStringBuilder",
    "java/lang/Character",
    "java/lang/Class",
    "java/lang/Double",
    "java/lang/Float",
    "java/lang/Math",
    "java/lang/StrictMath",
    "java/lang/String",
    "java/lang/StringBuilder",
    "java/lang/StringFactory",
    "java/lang/Throwable",
    "java/lang/invoke/MethodHandle",
    "java/lang/invoke/MethodHandleImpl",
    "java/lang/invoke/VarHandle",
    "java/lang/ref/FinalizerReference",
    "java/lang/ref/Reference",
    "java/lang/reflect/Array",
    "java/lang/reflect/Constructor",
    "java/lang/reflect/Executable",
    "java/lang/reflect/Field",
    "java/lang/reflect/Method",
    "java/lang/reflect/Parameter",
    // Each session connects the code of the proxy classes in the image again.
    "java/lang/reflect/Proxy",
    "java/io/ObjectStreamClass",
    "java/util/Arrays",
    "java/util/concurrent/atomic/AtomicLong",
    "com/android/icu/util/CaseMapperNative",
    "com/android/icu/util/Icu4cMetadata",
    "jdk/internal/util/ArraysSupport",
    "libcore/util/CharsetUtils",
    "sun/misc/Version",
    // The numbers are those of the Linux that all sessions have.
    "android/system/OsConstants",
];

const SOME: &[(&str, &[&str])] = &[
    (
        "java/lang/Object",
        &["getClass", "identityHashCode", "identityHashCodeNative", "internalClone", "notify", "notifyAll"],
    ),
    (
        "java/lang/System",
        &[
            "arraycopy",
            "arraycopyBooleanUnchecked",
            "arraycopyByteUnchecked",
            "arraycopyCharUnchecked",
            "arraycopyShortUnchecked",
            "arraycopyIntUnchecked",
            "arraycopyLongUnchecked",
            "arraycopyFloatUnchecked",
            "arraycopyDoubleUnchecked",
            "mapLibraryName",
            "setIn0",
            "setOut0",
            "setErr0",
        ],
    ),
    ("java/lang/Thread", &["currentThread", "holdsLock", "interrupted", "isInterrupted"]),
    ("java/lang/VMClassLoader", &["findLoadedClass", "getBootClassPathEntries"]),
    // The key of an image has the user, the environment and the folder that all sessions start with.
    ("libcore/io/Linux", &["environ", "getenv", "geteuid", "getgid", "getpwuid", "getuid", "strerror"]),
    ("java/lang/UNIXProcess", &["initIDs"]),
    ("java/io/UnixFileSystem", &["initIDs"]),
    ("java/io/FileDescriptor", &["isSocket"]),
    ("sun/nio/fs/UnixNativeDispatcher", &["getcwd", "init"]),
    // A channel keeps the number of a thread only while it reads, and to close a file of the maker wakes nobody.
    ("sun/nio/ch/NativeThread", &["current"]),
    ("libcore/io/AsynchronousCloseMonitor", &["signalBlockedThreads"]),
    (
        "libcore/icu/ICU",
        &[
            "getAvailableLocalesNative",
            "getCldrVersion",
            "getISO3Country",
            "getISO3Language",
            "getISOCountriesNative",
            "getISOLanguagesNative",
            "getIcuVersion",
            "getScript",
            "getUnicodeVersion",
        ],
    ),
    ("com/android/icu/charset/NativeConverter", &[]),
    ("com/android/icu/text/TimeZoneNamesNative", &["fillZoneStringsNative"]),
    ("com/android/icu/util/regex/PatternNative", &["getMatchedGroupIndexImpl", "getNativeFinalizer"]),
    ("com/android/icu/util/regex/MatcherNative", &["getNativeFinalizer", "groupCountImpl"]),
    (
        "com/android/org/conscrypt/NativeCrypto",
        &["clinit", "usesBoringSsl_FIPS_mode", "EVP_has_aes_hardware", "get_cipher_names"],
    ),
    ("libcore/math/NativeBN", &["bn2litEndInts"]),
    ("java/util/zip/Adler32", &[]),
    ("java/util/zip/CRC32", &[]),
    ("java/util/zip/Inflater", &[]),
    ("java/util/zip/ZipFile", &[]),
    ("java/util/jar/JarFile", &[]),
    ("dalvik/system/VMStack", &["getCallingClassLoader", "getClosestUserClassLoader", "getStackClass2"]),
    (
        "dalvik/system/VMRuntime",
        &[
            "bootClassPath",
            "getNotifyNativeInterval",
            "getSdkVersionNative",
            "is64Bit",
            "newNonMovableArray",
            "newUnpaddedArray",
            // Memory of the host that dies with an object counts from the start of a session.
            "registerNativeAllocation",
            "vmLibrary",
            "vmVersion",
        ],
    ),
];

/// Natives that make or change objects of the host, see [`ahead_again`](crate::ClassNatives::ahead_again).
const AGAIN: &[(&str, &[&str])] = &[
    ("com/android/icu/util/regex/PatternNative", &["compileImpl", "openMatcherImpl"]),
    ("com/android/icu/util/regex/MatcherNative", &["setInputImpl", "matchesImpl", "findNextImpl"]),
    // Cleaners free with it what the others here have made.
    ("libcore/util/NativeAllocationRegistry", &["applyFreeFunction"]),
    ("libcore/math/NativeBN", &["BN_new", "BN_free", "litEndInts2bn", "BN_mul", "BN_div", "BN_mod_exp"]),
];

/// Access to fields and arrays. Accesses by address are in the list with the same names, but only memory that an
/// initializer cannot get has addresses.
const UNSAFE: &[&str] = &[
    "getBoolean",
    "putBoolean",
    "getByte",
    "putByte",
    "getChar",
    "putChar",
    "getShort",
    "putShort",
    "getInt",
    "putInt",
    "getLong",
    "putLong",
    "getFloat",
    "putFloat",
    "getDouble",
    "putDouble",
    "getIntVolatile",
    "putIntVolatile",
    "getLongVolatile",
    "putLongVolatile",
    "putOrderedInt",
    "putOrderedLong",
    "putOrderedObject",
    "compareAndSwapInt",
    "compareAndSwapLong",
    "compareAndSwapObject",
    "getAndAddInt",
    "getAndAddLong",
    "getAndSetInt",
    "getAndSetLong",
    "getArrayBaseOffsetForComponentType",
    "getArrayIndexScaleForComponentType",
    "addressSize",
    "pageSize",
];

pub(super) fn register(reg: &mut Registry) {
    for class in ALL {
        reg.class(class).ahead(&[]);
    }
    // No names stand for all natives of the class.
    for (class, names) in SOME {
        reg.class(class).ahead(names);
    }
    for (class, names) in AGAIN {
        reg.class(class).ahead_again(names);
    }
    let objects = ["getObject", "putObject", "getObjectVolatile", "putObjectVolatile", "getAndSetObject"];
    reg.class("sun/misc/Unsafe").ahead(UNSAFE).ahead(&objects);
    let objects = ["getReference", "putReference", "getReferenceVolatile", "putReferenceVolatile"];
    let swaps = ["compareAndSetInt", "compareAndSetLong", "compareAndSetReference"];
    reg.class("jdk/internal/misc/Unsafe").ahead(UNSAFE).ahead(&objects).ahead(&swaps);
    // Descriptors come from `open`, so the others work on files of the platform too.
    reg.class("libcore/io/Linux")
        .ahead(&["close", "fstat", "lseek", "preadBytes", "readBytes", "android_fdsan_exchange_owner_tag"])
        .ahead_if(&["access", "lstat", "open", "readlink", "realpath", "stat"], |env, args| {
            of_session(env, args, 1)
        });
    // The thread that asks is running, in the maker and in each session.
    reg.class("java/lang/Thread").ahead_if(&["nativeGetStatus"], |env, args| {
        (args.first() != Some(&env.peer.get().offset())).then(|| "another thread".into())
    });
    // `System` reads these for its properties.
    reg.class("libcore/io/Linux")
        .ahead_if(&["getpid", "uname"], |env, _| env.needs_other_start("the process"))
        // The first argument is `this`. These numbers ask for limits and memory.
        .ahead_if(&["sysconf"], |_, args| {
            matches!(args.get(1), Some(0x0b | 0x62 | 0x63)).then(|| "a limit of the process".into())
        });
    reg.class("java/lang/System")
        .ahead_if(&["specialProperties"], |env, _| env.needs_other_start("the properties"));
    reg.class("dalvik/system/VMRuntime")
        .ahead_if(&["classPath", "properties"], |env, _| env.needs_other_start("the properties"));
    // The libraries of the platform are in this program. Its classes give their loader as null or as the object for it.
    reg.class("java/lang/Runtime").ahead_if(&["nativeLoad"], |env, args| {
        let loader = Ref::from_offset(args.get(1).copied().unwrap_or(0));
        let is_boot = loader.is_null() || env.loader_of_object(loader).is_ok_and(|l| l.is_boot());
        (!is_boot).then(|| "the loader of an app".into())
    });
    // An image cannot keep a mapping, and the maker makes sure that none stays.
    reg.class("sun/nio/ch/FileChannelImpl").ahead(&["initIDs", "map0", "position0", "unmap0"]);
    reg.class("sun/nio/ch/FileDispatcherImpl").ahead(&["close0", "pread0", "read0", "size0"]);
    reg.class("java/io/UnixFileSystem").ahead_if(
        &["canonicalize0", "getBooleanAttributes0", "getLastModifiedTime0", "list0"],
        |env, args| of_session(env, args, 1),
    );
}

/// The path in an argument, if it is not a file of the platform. Those are the same for each session with one image.
fn of_session(env: &Env, args: &[u32], at: usize) -> Option<String> {
    let path = env.text_of_argument(args, at).or_else(|| {
        let file = args.get(at).copied().filter(|w| env.vm().heap().is_object(*w))?;
        let path: Ref = env.field(Ref::from_offset(file), "path").ok()?;
        env.string(path).ok()
    })?;
    let is_platform = ["/system/", "/apex/"].iter().any(|start| path.starts_with(start));
    (!is_platform || path.contains("..")).then(|| format!("the file {path}"))
}
