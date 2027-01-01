//! The names of the functions of `JNIEnv`, for the message about an app that uses one in a wrong way.

/// Functions that stand alone in the table.
const SINGLE: [(usize, &str); 62] = [
    (4, "GetVersion"),
    (5, "DefineClass"),
    (6, "FindClass"),
    (7, "FromReflectedMethod"),
    (8, "FromReflectedField"),
    (9, "ToReflectedMethod"),
    (10, "GetSuperclass"),
    (11, "IsAssignableFrom"),
    (12, "ToReflectedField"),
    (13, "Throw"),
    (14, "ThrowNew"),
    (15, "ExceptionOccurred"),
    (16, "ExceptionDescribe"),
    (17, "ExceptionClear"),
    (18, "FatalError"),
    (19, "PushLocalFrame"),
    (20, "PopLocalFrame"),
    (21, "NewGlobalRef"),
    (22, "DeleteGlobalRef"),
    (23, "DeleteLocalRef"),
    (24, "IsSameObject"),
    (25, "NewLocalRef"),
    (26, "EnsureLocalCapacity"),
    (27, "AllocObject"),
    (31, "GetObjectClass"),
    (32, "IsInstanceOf"),
    (33, "GetMethodID"),
    (94, "GetFieldID"),
    (113, "GetStaticMethodID"),
    (144, "GetStaticFieldID"),
    (163, "NewString"),
    (164, "GetStringLength"),
    (165, "GetStringChars"),
    (166, "ReleaseStringChars"),
    (167, "NewStringUTF"),
    (168, "GetStringUTFLength"),
    (169, "GetStringUTFChars"),
    (170, "ReleaseStringUTFChars"),
    (171, "GetArrayLength"),
    (172, "NewObjectArray"),
    (173, "GetObjectArrayElement"),
    (174, "SetObjectArrayElement"),
    (215, "RegisterNatives"),
    (216, "UnregisterNatives"),
    (217, "MonitorEnter"),
    (218, "MonitorExit"),
    (219, "GetJavaVM"),
    (220, "GetStringRegion"),
    (221, "GetStringUTFRegion"),
    (222, "GetPrimitiveArrayCritical"),
    (223, "ReleasePrimitiveArrayCritical"),
    (224, "GetStringCritical"),
    (225, "ReleaseStringCritical"),
    (226, "NewWeakGlobalRef"),
    (227, "DeleteWeakGlobalRef"),
    (228, "ExceptionCheck"),
    (229, "NewDirectByteBuffer"),
    (230, "GetDirectBufferAddress"),
    (231, "GetDirectBufferCapacity"),
    (232, "GetObjectRefType"),
    (28, "NewObject"),
    (29, "NewObjectV"),
];

const TYPES: [&str; 10] =
    ["Object", "Boolean", "Byte", "Char", "Short", "Int", "Long", "Float", "Double", "Void"];
/// How the arguments come.
const FORMS: [&str; 3] = ["", "V", "A"];

/// The name of the function at a place of the table.
pub(super) fn name(index: usize) -> String {
    if let Some((_, name)) = SINGLE.iter().find(|(at, _)| *at == index) {
        return (*name).to_owned();
    }
    let call = |first: usize, kind: &str| {
        let at = index - first;
        format!("Call{kind}{}Method{}", TYPES[at / 3], FORMS[at % 3])
    };
    let field = |first: usize, verb: &str, kind: &str| format!("{verb}{kind}{}Field", TYPES[index - first]);
    // The groups for arrays have no objects.
    let array = |first: usize, verb: &str, end: &str| format!("{verb}{}Array{end}", TYPES[index - first + 1]);
    match index {
        30 => "NewObjectA".to_owned(),
        34..=63 => call(34, ""),
        64..=93 => call(64, "Nonvirtual"),
        95..=103 => field(95, "Get", ""),
        104..=112 => field(104, "Set", ""),
        114..=143 => call(114, "Static"),
        145..=153 => field(145, "Get", "Static"),
        154..=162 => field(154, "Set", "Static"),
        175..=182 => array(175, "New", ""),
        183..=190 => array(183, "Get", "Elements"),
        191..=198 => array(191, "Release", "Elements"),
        199..=206 => array(199, "Get", "Region"),
        207..=214 => array(207, "Set", "Region"),
        _ => format!("function {index}"),
    }
}

#[cfg(test)]
mod tests {
    use super::name;

    #[test]
    fn each_function_has_the_name_of_its_place() {
        let some = [33, 34, 36, 45, 63, 64, 95, 112, 114, 143, 145, 162, 175, 190, 191, 206, 214].map(name);
        assert_eq!(
            some,
            [
                "GetMethodID",
                "CallObjectMethod",
                "CallObjectMethodA",
                "CallCharMethodA",
                "CallVoidMethodA",
                "CallNonvirtualObjectMethod",
                "GetObjectField",
                "SetDoubleField",
                "CallStaticObjectMethod",
                "CallStaticVoidMethodA",
                "GetStaticObjectField",
                "SetStaticDoubleField",
                "NewBooleanArray",
                "GetDoubleArrayElements",
                "ReleaseBooleanArrayElements",
                "GetDoubleArrayRegion",
                "SetDoubleArrayRegion",
            ]
        );
        assert!((4..233).all(|index| !name(index).starts_with("function")));
    }
}
