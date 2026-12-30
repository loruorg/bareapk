//! Classes and fields that the runtime itself uses.

use crate::class::{Class, Method};
use crate::{Env, Thrown};

macro_rules! known {
    (classes { $($c:ident = $name:literal,)* } holders { $($h:ident = $holder:literal,)* } fields { $($f:ident = $of:ident . $field:literal,)* }
     methods { $($m:ident = $on:ident . $method:literal $sig:literal,)* }) => {
        pub(crate) struct Known {
            $(pub $c: &'static Class,)*
            $(pub $f: u32,)*
            $(pub $m: &'static Method,)*
        }

        impl Known {
            pub fn load(env: &Env) -> Result<Known, Thrown> {
                $(let $c = env.find_class_static($name)?;)*
                $(let $h = env.find_class_static($holder)?;)*
                let field = |class: &'static Class, name: &str| {
                    class.find_field(name, None).map(|f| f.offset).ok_or_else(|| {
                        env.throw("java/lang/NoSuchFieldError", &format!("{}.{name}", class.name()))
                    })
                };
                let method = |class: &'static Class, name: &str, sig: &str| {
                    class.find_own_method(name, sig).ok_or_else(|| {
                        env.throw("java/lang/NoSuchMethodError", &format!("{}.{name}{sig}", class.name()))
                    })
                };
                Ok(Known {
                    $($c,)*
                    $($f: field($of, $field)?,)*
                    $($m: method($on, $method, $sig)?,)*
                })
            }
        }
    };
}

known! {
    classes {
        object = "java/lang/Object",
        class = "java/lang/Class",
        string = "java/lang/String",
        string_factory = "java/lang/StringFactory",
        throwable = "java/lang/Throwable",
        error = "java/lang/Error",
        class_not_found = "java/lang/ClassNotFoundException",
        thread = "java/lang/Thread",
        thread_group = "java/lang/ThreadGroup",
        class_loader = "java/lang/ClassLoader",
        method_handle = "java/lang/invoke/MethodHandle",
        var_handle = "java/lang/invoke/VarHandle",
        executable = "java/lang/reflect/Executable",
        method = "java/lang/reflect/Method",
        constructor = "java/lang/reflect/Constructor",
        field = "java/lang/reflect/Field",
        proxy = "java/lang/reflect/Proxy",
    }
    // Only their members are used.
    holders {
        base_dex_loader = "dalvik/system/BaseDexClassLoader",
        dex_path_list = "dalvik/system/DexPathList",
        dex_element = "dalvik/system/DexPathList$Element",
        dex_file = "dalvik/system/DexFile",
        reference = "java/lang/ref/Reference",
        reference_queue = "java/lang/ref/ReferenceQueue",
        finalizer_reference = "java/lang/ref/FinalizerReference",
        method_type = "java/lang/invoke/MethodType",
        builder = "java/lang/AbstractStringBuilder",
    }
    fields {
        referent = reference."referent",
        pending_next = reference."pendingNext",
        zombie = finalizer_reference."zombie",
        backtrace = throwable."backtrace",
        thread_peer = thread."nativePeer",
        thread_name = thread."name",
        thread_priority = thread."priority",
        thread_group_of = thread."group",
        loader_parent = class_loader."parent",
        path_list = base_dex_loader."pathList",
        shared_loaders = base_dex_loader."sharedLibraryLoaders",
        shared_loaders_after = base_dex_loader."sharedLibraryLoadersAfter",
        dex_elements = dex_path_list."dexElements",
        element_file = dex_element."dexFile",
        dex_cookie = dex_file."mCookie",
        class_name = class."name",
        class_methods = class."methods",
        executable_class = executable."declaringClass",
        executable_method = executable."artMethod",
        executable_access = executable."accessFlags",
        executable_index = executable."dexMethodIndex",
        executable_overridden = executable."declaringClassOfOverriddenMethod",
        field_class = field."declaringClass",
        field_type = field."type",
        field_access = field."accessFlags",
        field_offset = field."offset",
        field_index = field."artFieldIndex",
        handle_member = method_handle."artFieldOrMethod",
        handle_kind = method_handle."handleKind",
        handle_type = method_handle."type",
        type_params = method_type."ptypes",
        type_result = method_type."rtype",
        proxy_handler = proxy."h",
        builder_value = builder."value",
        builder_coder = builder."coder",
        builder_count = builder."count",
    }
    methods {
        loader_load_class = class_loader."loadClass" "(Ljava/lang/String;)Ljava/lang/Class;",
        finalizer_add = finalizer_reference."add" "(Ljava/lang/Object;)V",
        queue_add = reference_queue."add" "(Ljava/lang/ref/Reference;)V",
        thread_run = thread."run" "()V",
        dispatch_uncaught = thread."dispatchUncaughtException" "(Ljava/lang/Throwable;)V",
        group_remove = thread_group."threadTerminated" "(Ljava/lang/Thread;)V",
    }
}

/// Places of the fields of `java.lang.Class`, which are needed before all others.
pub(crate) struct MirrorFields {
    pub access_flags: u32,
    pub super_class: u32,
    pub component_type: u32,
    pub class_loader: u32,
    pub dex_class_def_index: u32,
    pub object_size: u32,
    pub primitive_type: u32,
}

impl MirrorFields {
    pub fn of(class: &'static Class) -> Option<MirrorFields> {
        let at = |name| class.find_field(name, None).map(|f| f.offset);
        Some(MirrorFields {
            access_flags: at("accessFlags")?,
            super_class: at("superClass")?,
            component_type: at("componentType")?,
            class_loader: at("classLoader")?,
            dex_class_def_index: at("dexClassDefIndex")?,
            object_size: at("objectSize")?,
            primitive_type: at("primitiveType")?,
        })
    }
}
