use super::find;

const CLASSES: [&str; 15] = [
    "android/opengl/EGL14",
    "android/opengl/EGL15",
    "android/opengl/EGLExt",
    "android/opengl/GLES10",
    "android/opengl/GLES10Ext",
    "android/opengl/GLES11",
    "android/opengl/GLES11Ext",
    "android/opengl/GLES20",
    "android/opengl/GLES30",
    "android/opengl/GLES31",
    "android/opengl/GLES31Ext",
    "android/opengl/GLES32",
    "android/opengl/GLUtils",
    "com/google/android/gles_jni/EGLImpl",
    "com/google/android/gles_jni/GLImpl",
];

#[test]
fn every_native_method_has_code() {
    let Some(env) = crate::tests::runtime() else { return };
    let mut missing = Vec::new();
    for name in CLASSES {
        let class = env.find_class(name).unwrap();
        for method in class.declared_methods().iter().filter(|m| m.is_native()) {
            if find(&env, method).is_none() {
                missing.push(format!("{name}.{}{}", method.name(), method.descriptor()));
            }
        }
    }
    assert!(missing.is_empty(), "{} methods\n{}", missing.len(), missing.join("\n"));
}
