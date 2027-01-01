// The native side of `Jni.java`.
#define _GNU_SOURCE
#include <errno.h>
#include <jni.h>
#include <pthread.h>
#include <semaphore.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

static JavaVM *vm;
static jclass jni_class;
static jmethodID same_i;

#define FN(type, name) JNIEXPORT type JNICALL Java_Jni_##name
#define LOAD_FAILED -1

// Text that is collected piece by piece.
typedef struct { char s[4096]; int n; } Out;
static void put(Out *o, const char *f, ...) {
    va_list a;
    va_start(a, f);
    o->n += vsnprintf(o->s + o->n, sizeof o->s - (size_t)o->n, f, a);
    va_end(a);
}
static void put_string(JNIEnv *env, Out *o, jstring s) {
    if (!s) { put(o, "null"); return; }
    const char *c = (*env)->GetStringUTFChars(env, s, NULL);
    put(o, "%s", c);
    (*env)->ReleaseStringUTFChars(env, s, c);
}
static jstring done(JNIEnv *env, Out *o) { return (*env)->NewStringUTF(env, o->s); }

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *v, void *reserved) {
    (void)reserved;
    vm = v;
    JNIEnv *env;
    if ((*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK) return LOAD_FAILED;
    jclass c = (*env)->FindClass(env, "Jni");
    if (!c) return LOAD_FAILED;
    jni_class = (*env)->NewGlobalRef(env, c);
    same_i = (*env)->GetStaticMethodID(env, c, "sameI", "(I)I");
    return JNI_VERSION_1_6;
}

FN(jstring, join)(JNIEnv *env, jclass k, jboolean z, jbyte b, jchar c, jshort s, jint i, jlong j, jfloat f, jdouble d, jstring l) {
    (void)k;
    Out o = {.n = 0};
    put(&o, "%d %d %d %d %d %lld %g %g ", z, b, c, s, i, (long long)j, f, d);
    put_string(env, &o, l);
    return done(env, &o);
}

FN(jdouble, many)(JNIEnv *env, jclass k, jint a, jlong b, jint c, jlong d, jint e, jlong f, jint g, jlong h, jint i, jlong j,
                  jfloat l, jdouble m, jfloat n, jdouble o, jfloat p, jdouble q, jfloat r, jdouble s, jfloat t, jdouble u) {
    (void)env; (void)k;
    double x = a + 2.0 * b + 3.0 * c + 4.0 * d + 5.0 * e + 6.0 * f + 7.0 * g + 8.0 * h + 9.0 * i + 10.0 * j;
    return x + l * 0.5 + m * 0.25 + n * 0.125 + o + p * 2 + q * 3 + r * 4 + s * 5 + t * 6 + u * 7;
}

FN(jboolean, flip)(JNIEnv *e, jclass k, jboolean v) { (void)e; (void)k; return !v; }
FN(jbyte, next__B)(JNIEnv *e, jclass k, jbyte v) { (void)e; (void)k; return (jbyte)(v + 1); }
FN(jchar, next__C)(JNIEnv *e, jclass k, jchar v) { (void)e; (void)k; return (jchar)(v + 1); }
FN(jshort, next__S)(JNIEnv *e, jclass k, jshort v) { (void)e; (void)k; return (jshort)(v + 1); }
FN(jint, next__I)(JNIEnv *e, jclass k, jint v) { (void)e; (void)k; return v + 1; }
FN(jlong, next__J)(JNIEnv *e, jclass k, jlong v) { (void)e; (void)k; return v + 1; }
FN(jfloat, next__F)(JNIEnv *e, jclass k, jfloat v) { (void)e; (void)k; return v + 1; }
FN(jdouble, next__D)(JNIEnv *e, jclass k, jdouble v) { (void)e; (void)k; return v + 1; }
FN(jobject, same)(JNIEnv *e, jclass k, jobject v) { (void)e; (void)k; return v; }

FN(jstring, fields)(JNIEnv *env, jobject me) {
    Out o = {.n = 0};
    jclass k = (*env)->GetObjectClass(env, me);
#define ID(n, t) jfieldID f_##n = (*env)->GetFieldID(env, k, #n, t)
    ID(z, "Z"); ID(b, "B"); ID(c, "C"); ID(s, "S"); ID(i, "I"); ID(j, "J"); ID(f, "F"); ID(d, "D");
    ID(l, "Ljava/lang/String;"); ID(base, "Ljava/lang/String;");
    put(&o, "%d %d %d %d %d %lld %g %g ", (*env)->GetBooleanField(env, me, f_z), (*env)->GetByteField(env, me, f_b),
        (*env)->GetCharField(env, me, f_c), (*env)->GetShortField(env, me, f_s), (*env)->GetIntField(env, me, f_i),
        (long long)(*env)->GetLongField(env, me, f_j), (*env)->GetFloatField(env, me, f_f), (*env)->GetDoubleField(env, me, f_d));
    put_string(env, &o, (*env)->GetObjectField(env, me, f_l));
    put(&o, " ");
    put_string(env, &o, (*env)->GetObjectField(env, me, f_base));
    (*env)->SetBooleanField(env, me, f_z, JNI_FALSE);
    (*env)->SetByteField(env, me, f_b, 100);
    (*env)->SetCharField(env, me, f_c, 'y');
    (*env)->SetShortField(env, me, f_s, 1234);
    (*env)->SetIntField(env, me, f_i, -9);
    (*env)->SetLongField(env, me, f_j, 1LL << 50);
    (*env)->SetFloatField(env, me, f_f, -0.5f);
    (*env)->SetDoubleField(env, me, f_d, 1e-3);
    (*env)->SetObjectField(env, me, f_l, (*env)->NewStringUTF(env, "changed"));
    jfieldID count = (*env)->GetStaticFieldID(env, k, "count", "I");
    jfieldID name = (*env)->GetStaticFieldID(env, k, "name", "Ljava/lang/String;");
    jfieldID ratio = (*env)->GetStaticFieldID(env, k, "ratio", "D");
    put(&o, " %d %g ", (*env)->GetStaticIntField(env, k, count), (*env)->GetStaticDoubleField(env, k, ratio));
    put_string(env, &o, (*env)->GetStaticObjectField(env, k, name));
    (*env)->SetStaticIntField(env, k, count, 42);
    (*env)->SetStaticDoubleField(env, k, ratio, 0.75);
    (*env)->SetStaticObjectField(env, k, name, NULL);
    jfieldID none = (*env)->GetFieldID(env, k, "none", "I");
    put(&o, " %d %d", none == NULL, (*env)->ExceptionCheck(env));
    (*env)->ExceptionClear(env);
    return done(env, &o);
}

// The form with a `va_list`, which only a function with variable arguments can make.
#define LIST(type, name) \
    static type name##_v(JNIEnv *env, jobject o, jmethodID m, ...) { \
        va_list a; va_start(a, m); type r = (*env)->name##V(env, o, m, a); va_end(a); return r; }
LIST(jboolean, CallBooleanMethod) LIST(jbyte, CallByteMethod) LIST(jchar, CallCharMethod) LIST(jshort, CallShortMethod)
LIST(jint, CallIntMethod) LIST(jlong, CallLongMethod) LIST(jfloat, CallFloatMethod) LIST(jdouble, CallDoubleMethod)
LIST(jobject, CallObjectMethod) LIST(jint, CallStaticIntMethod) LIST(jdouble, CallStaticDoubleMethod)
LIST(jobject, NewObject)
static void CallVoidMethod_v(JNIEnv *env, jobject o, jmethodID m, ...) {
    va_list a; va_start(a, m); (*env)->CallVoidMethodV(env, o, m, a); va_end(a);
}

FN(jstring, calls)(JNIEnv *env, jobject me, jint form) {
    Out o = {.n = 0};
    jclass k = (*env)->GetObjectClass(env, me);
#define METHOD(n, t) jmethodID m_##n = (*env)->GetMethodID(env, k, "get" #n, t)
    METHOD(Z, "(Z)Z"); METHOD(B, "(B)B"); METHOD(C, "(C)C"); METHOD(S, "(S)S");
    METHOD(I, "(IJIDIFIJIDLjava/lang/String;)I"); METHOD(J, "(J)J"); METHOD(F, "(FD)F"); METHOD(D, "(DF)D");
    METHOD(L, "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/String;"); METHOD(V, "(I)V");
    jstring text = (*env)->NewStringUTF(env, "four");
#define CALL(T, letter, args, ...) \
    (form == 0 ? (*env)->Call##T##Method(env, me, m_##letter, __VA_ARGS__) \
     : form == 1 ? Call##T##Method_v(env, me, m_##letter, __VA_ARGS__) \
                 : (*env)->Call##T##MethodA(env, me, m_##letter, (jvalue[])args))
#define A(...) {__VA_ARGS__}
    put(&o, "%d ", CALL(Boolean, Z, A({.z = 0}), JNI_FALSE));
    put(&o, "%d ", CALL(Byte, B, A({.b = -60}), -60));
    put(&o, "%d ", CALL(Char, C, A({.c = 'a'}), 'a'));
    put(&o, "%d ", CALL(Short, S, A({.s = 12}), 12));
    put(&o, "%d ", CALL(Int, I, A({.i = 1}, {.j = 1LL << 20}, {.i = 3}, {.d = 0.5}, {.i = 5}, {.f = 0.25f}, {.i = 7}, {.j = -8},
                                  {.i = 9}, {.d = 1000}, {.l = text}),
                        1, (jlong)1 << 20, 3, 0.5, 5, 0.25f, 7, (jlong)-8, 9, 1000.0, text));
    put(&o, "%lld ", (long long)CALL(Long, J, A({.j = -(1LL << 35)}), -((jlong)1 << 35)));
    put(&o, "%g ", CALL(Float, F, A({.f = 0.5f}, {.d = 2}), 0.5f, 2.0));
    put(&o, "%g ", CALL(Double, D, A({.d = 0.5}, {.f = 3}), 0.5, 3.0f));
    put_string(env, &o, CALL(Object, L, A({.l = NULL}, {.l = text}), NULL, text));
    CALL(Void, V, A({.i = 77 + form}), 77 + form);
    put(&o, " %d", (*env)->GetIntField(env, me, (*env)->GetFieldID(env, k, "i", "I")));
    jvalue one = {.i = 5}, half = {.d = 0.5};
    jmethodID same_d = (*env)->GetStaticMethodID(env, k, "sameD", "(D)D");
    put(&o, " %d %g", form == 0 ? (*env)->CallStaticIntMethod(env, k, same_i, 5)
                      : form == 1 ? CallStaticIntMethod_v(env, k, same_i, 5) : (*env)->CallStaticIntMethodA(env, k, same_i, &one),
        form == 0 ? (*env)->CallStaticDoubleMethod(env, k, same_d, 0.5)
        : form == 1 ? CallStaticDoubleMethod_v(env, k, same_d, 0.5) : (*env)->CallStaticDoubleMethodA(env, k, same_d, &half));
    jclass up = (*env)->GetSuperclass(env, k);
    jmethodID who = (*env)->GetMethodID(env, up, "who", "()Ljava/lang/String;");
    put(&o, " ");
    put_string(env, &o, (*env)->CallObjectMethod(env, me, who));
    put(&o, " ");
    put_string(env, &o, (*env)->CallNonvirtualObjectMethod(env, me, up, who));
    return done(env, &o);
}

FN(jstring, objects)(JNIEnv *env, jobject me) {
    Out o = {.n = 0};
    jclass builder = (*env)->FindClass(env, "java/lang/StringBuilder");
    jmethodID init = (*env)->GetMethodID(env, builder, "<init>", "(Ljava/lang/String;)V");
    jmethodID append = (*env)->GetMethodID(env, builder, "append", "(I)Ljava/lang/StringBuilder;");
    jmethodID to_string = (*env)->GetMethodID(env, builder, "toString", "()Ljava/lang/String;");
    jstring start = (*env)->NewStringUTF(env, "n=");
    jvalue v = {.l = start};
    jobject b[3] = {(*env)->NewObject(env, builder, init, start), NewObject_v(env, builder, init, start),
                    (*env)->NewObjectA(env, builder, init, &v)};
    for (int i = 0; i < 3; i++) {
        (*env)->CallObjectMethod(env, b[i], append, i);
        put_string(env, &o, (*env)->CallObjectMethod(env, b[i], to_string));
        put(&o, " ");
    }
    // A constructor of a string.
    jclass string = (*env)->FindClass(env, "java/lang/String");
    jcharArray chars = (*env)->NewCharArray(env, 3);
    (*env)->SetCharArrayRegion(env, chars, 0, 3, (jchar[]){'a', 'b', 0xe9});
    put_string(env, &o, (*env)->NewObject(env, string, (*env)->GetMethodID(env, string, "<init>", "([C)V"), chars));
    jclass runnable = (*env)->FindClass(env, "java/lang/Runnable");
    jclass mine = (*env)->GetObjectClass(env, me);
    put(&o, " %d%d%d%d", (*env)->IsInstanceOf(env, me, runnable), (*env)->IsInstanceOf(env, start, runnable),
        (*env)->IsInstanceOf(env, NULL, runnable), (*env)->IsAssignableFrom(env, mine, runnable));
    put(&o, " %d %d", (*env)->GetSuperclass(env, (*env)->FindClass(env, "java/lang/Object")) == NULL,
        (*env)->IsSameObject(env, mine, jni_class));
    jclass array = (*env)->FindClass(env, "[Ljava/lang/String;");
    jobjectArray strings = (*env)->NewObjectArray(env, 2, string, start);
    put(&o, " %d", (*env)->IsInstanceOf(env, strings, array));
    jobject raw = (*env)->AllocObject(env, mine);
    put(&o, " %d", (*env)->GetIntField(env, raw, (*env)->GetFieldID(env, mine, "i", "I")));
    jclass missing = (*env)->FindClass(env, "no/such/Thing");
    put(&o, " %d %d", missing == NULL, (*env)->ExceptionCheck(env));
    (*env)->ExceptionClear(env);
    return done(env, &o);
}

FN(jstring, exceptions)(JNIEnv *env, jclass k, jobject r) {
    (void)k;
    Out o = {.n = 0};
    jmethodID run = (*env)->GetMethodID(env, (*env)->FindClass(env, "java/lang/Runnable"), "run", "()V");
    (*env)->CallVoidMethod(env, r, run);
    jthrowable t = (*env)->ExceptionOccurred(env);
    put(&o, "%d ", (*env)->ExceptionCheck(env));
    (*env)->ExceptionClear(env);
    put(&o, "%d ", (*env)->ExceptionCheck(env));
    jmethodID message = (*env)->GetMethodID(env, (*env)->FindClass(env, "java/lang/Throwable"), "getMessage", "()Ljava/lang/String;");
    put_string(env, &o, (*env)->CallObjectMethod(env, t, message));
    (*env)->Throw(env, t);
    jthrowable again = (*env)->ExceptionOccurred(env);
    (*env)->ExceptionClear(env);
    put(&o, " %d", (*env)->IsSameObject(env, t, again));
    (*env)->GetStaticMethodID(env, jni_class, "sameI", "()V");
    t = (*env)->ExceptionOccurred(env);
    (*env)->ExceptionClear(env);
    put(&o, " %d", (*env)->IsInstanceOf(env, t, (*env)->FindClass(env, "java/lang/NoSuchMethodError")));
    return done(env, &o);
}

FN(void, raise)(JNIEnv *env, jclass k, jstring text) {
    (void)k;
    const char *c = (*env)->GetStringUTFChars(env, text, NULL);
    (*env)->ThrowNew(env, (*env)->FindClass(env, "java/io/IOException"), c);
    // Allowed while an exception waits.
    (*env)->ReleaseStringUTFChars(env, text, c);
}

FN(jstring, arrays)(JNIEnv *env, jclass k, jintArray ints, jbyteArray bytes, jdoubleArray doubles, jobjectArray objects) {
    (void)k;
    Out o = {.n = 0};
    jint part[3];
    (*env)->GetIntArrayRegion(env, ints, 1, 3, part);
    put(&o, "%d %d%d%d ", (*env)->GetArrayLength(env, ints), part[0], part[1], part[2]);
    jint *all = (*env)->GetIntArrayElements(env, ints, NULL);
    all[0] = 50;
    (*env)->ReleaseIntArrayElements(env, ints, all, 0);
    (*env)->SetIntArrayRegion(env, ints, 4, 1, (jint[]){10});
    char *raw = (*env)->GetPrimitiveArrayCritical(env, bytes, NULL);
    raw[0] = 'J';
    (*env)->ReleasePrimitiveArrayCritical(env, bytes, raw, 0);
    jdouble *d = (*env)->GetDoubleArrayElements(env, doubles, NULL);
    d[1] *= 2;
    put(&o, "%g ", d[0]);
    (*env)->ReleaseDoubleArrayElements(env, doubles, d, 0);
    put_string(env, &o, (*env)->GetObjectArrayElement(env, objects, 0));
    (*env)->SetObjectArrayElement(env, objects, 1, (*env)->NewStringUTF(env, "b"));
    (*env)->GetIntArrayRegion(env, ints, 3, 3, part);
    put(&o, " %d", (*env)->ExceptionCheck(env));
    (*env)->ExceptionClear(env);
    (*env)->GetObjectArrayElement(env, objects, 3);
    put(&o, " %d", (*env)->ExceptionCheck(env));
    (*env)->ExceptionClear(env);
    jlongArray longs = (*env)->NewLongArray(env, 1000);
    jlong *l = (*env)->GetLongArrayElements(env, longs, NULL);
    for (int i = 0; i < 1000; i++) l[i] = i;
    (*env)->ReleaseLongArrayElements(env, longs, l, 0);
    jlong last;
    (*env)->GetLongArrayRegion(env, longs, 999, 1, &last);
    put(&o, " %lld", (long long)last);
    return done(env, &o);
}

FN(jstring, strings)(JNIEnv *env, jclass k, jstring s) {
    (void)k;
    Out o = {.n = 0};
    jsize n = (*env)->GetStringLength(env, s);
    put(&o, "%d %d ", n, (*env)->GetStringUTFLength(env, s));
    const jchar *c = (*env)->GetStringChars(env, s, NULL);
    unsigned sum = 0;
    for (int i = 0; i < n; i++) sum = sum * 31 + c[i];
    (*env)->ReleaseStringChars(env, s, c);
    const jchar *critical = (*env)->GetStringCritical(env, s, NULL);
    unsigned again = 0;
    for (int i = 0; i < n; i++) again = again * 31 + critical[i];
    (*env)->ReleaseStringCritical(env, s, critical);
    put(&o, "%u %d ", sum, sum == again);
    if (n >= 3) {
        jchar two[2];
        char text[16];
        (*env)->GetStringRegion(env, s, 1, 2, two);
        (*env)->GetStringUTFRegion(env, s, 1, 2, text);
        put(&o, "%d %d %s ", two[0], two[1], text);
        put_string(env, &o, (*env)->NewString(env, two, 2));
    }
    (*env)->GetStringRegion(env, s, 0, n + 1, NULL);
    put(&o, " %d", (*env)->ExceptionCheck(env));
    (*env)->ExceptionClear(env);
    jstring none = (*env)->NewString(env, NULL, 0);
    put(&o, " empty %d", none != NULL ? (*env)->GetStringLength(env, none) : -1);
    return done(env, &o);
}

FN(jstring, references)(JNIEnv *env, jclass k, jobject x) {
    (void)k;
    Out o = {.n = 0};
    jobject global = (*env)->NewGlobalRef(env, x);
    jweak weak = (*env)->NewWeakGlobalRef(env, x);
    jobject local = (*env)->NewLocalRef(env, weak);
    put(&o, "%d%d%d%d ", (*env)->IsSameObject(env, x, global), (*env)->IsSameObject(env, x, weak),
        (*env)->IsSameObject(env, x, local), (*env)->IsSameObject(env, x, NULL));
    put(&o, "%d%d%d ", (*env)->GetObjectRefType(env, local), (*env)->GetObjectRefType(env, global),
        (*env)->GetObjectRefType(env, weak));
    (*env)->DeleteLocalRef(env, local);
    (*env)->DeleteGlobalRef(env, global);
    (*env)->DeleteWeakGlobalRef(env, weak);
    (*env)->PushLocalFrame(env, 16);
    jstring kept = NULL;
    for (int i = 0; i < 10; i++) {
        char text[8];
        snprintf(text, sizeof text, "r%d", i);
        kept = (*env)->NewStringUTF(env, text);
    }
    kept = (*env)->PopLocalFrame(env, kept);
    // Many references that nobody gives back, with collections in between.
    for (int i = 0; i < 20000; i++) {
        jobject big = (*env)->NewByteArray(env, 10000);
        (*env)->DeleteLocalRef(env, big);
    }
    put_string(env, &o, kept);
    put(&o, " %d", (*env)->EnsureLocalCapacity(env, 100));
    return done(env, &o);
}

typedef struct { jobject target; int number; long result; } Job;
static void *work(void *p) {
    Job *job = p;
    JNIEnv *env = NULL;
    long before = (*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6);
    JavaVMAttachArgs args = {JNI_VERSION_1_6, "worker", NULL};
    (*vm)->AttachCurrentThread(vm, (void *)&env, &args);
    jclass thread = (*env)->FindClass(env, "java/lang/Thread");
    jobject me = (*env)->CallStaticObjectMethod(env, thread, (*env)->GetStaticMethodID(env, thread, "currentThread", "()Ljava/lang/Thread;"));
    jstring name = (*env)->CallObjectMethod(env, me, (*env)->GetMethodID(env, thread, "getName", "()Ljava/lang/String;"));
    const char *text = (*env)->GetStringUTFChars(env, name, NULL);
    int named = !strcmp(text, "worker");
    (*env)->ReleaseStringUTFChars(env, name, text);
    long sum = 0;
    for (int i = 0; i < 200; i++) {
        sum += (*env)->CallStaticIntMethod(env, jni_class, same_i, i * job->number);
        (*env)->DeleteLocalRef(env, (*env)->NewStringUTF(env, "garbage"));
    }
    (*vm)->DetachCurrentThread(vm);
    long after = (*vm)->GetEnv(vm, (void **)&env, JNI_VERSION_1_6);
    job->result = before == JNI_EDETACHED && after == JNI_EDETACHED && named ? sum : -1;
    return NULL;
}

FN(jstring, threads)(JNIEnv *env, jclass k, jobject target, jint count) {
    (void)k;
    Out o = {.n = 0};
    pthread_t t[16];
    Job jobs[16];
    jobject global = (*env)->NewGlobalRef(env, target);
    for (int i = 0; i < count; i++) {
        jobs[i] = (Job){global, i, 0};
        pthread_create(&t[i], NULL, work, &jobs[i]);
    }
    for (int i = 0; i < count; i++) {
        pthread_join(t[i], NULL);
        put(&o, "%ld ", jobs[i].result);
    }
    (*env)->DeleteGlobalRef(env, global);
    return done(env, &o);
}

FN(jstring, buffers)(JNIEnv *env, jclass k, jobject direct, jobject heap) {
    (void)k;
    Out o = {.n = 0};
    int *p = (*env)->GetDirectBufferAddress(env, direct);
    p[0] = 123456;
    put(&o, "%lld %d ", (long long)(*env)->GetDirectBufferCapacity(env, direct), (*env)->GetDirectBufferAddress(env, heap) == NULL);
    static char mine[16] = "own memory";
    jobject b = (*env)->NewDirectByteBuffer(env, mine, sizeof mine);
    jmethodID get = (*env)->GetMethodID(env, (*env)->FindClass(env, "java/nio/ByteBuffer"), "get", "(I)B");
    put(&o, "%c%c", (*env)->CallByteMethod(env, b, get, 0), (*env)->CallByteMethod(env, b, get, 4));
    return done(env, &o);
}

FN(jstring, reflection)(JNIEnv *env, jclass k, jobject method, jobject field, jobject target) {
    (void)k;
    Out o = {.n = 0};
    jmethodID m = (*env)->FromReflectedMethod(env, method);
    jfieldID f = (*env)->FromReflectedField(env, field);
    put(&o, "%d %d ", (*env)->CallStaticIntMethod(env, jni_class, m, 31), (*env)->GetIntField(env, target, f));
    jobject back = (*env)->ToReflectedMethod(env, jni_class, same_i, JNI_TRUE);
    jobject other = (*env)->ToReflectedField(env, jni_class, f, JNI_FALSE);
    jclass object = (*env)->FindClass(env, "java/lang/Object");
    jmethodID equals = (*env)->GetMethodID(env, object, "equals", "(Ljava/lang/Object;)Z");
    put(&o, "%d %d", (*env)->CallBooleanMethod(env, method, equals, back), (*env)->CallBooleanMethod(env, field, equals, other));
    return done(env, &o);
}

FN(jint, locked)(JNIEnv *env, jclass k, jobject lock, jintArray counter, jint rounds) {
    (void)k;
    for (int i = 0; i < rounds; i++) {
        (*env)->MonitorEnter(env, lock);
        jint v;
        (*env)->GetIntArrayRegion(env, counter, 0, 1, &v);
        v++;
        (*env)->SetIntArrayRegion(env, counter, 0, 1, &v);
        (*env)->MonitorExit(env, lock);
    }
    return 0;
}

// A collector stops all threads that it knows with a signal, also those that are in Java code.
enum { STOP = SIGXCPU, GO = SIGPWR };
static struct { pthread_t thread; pid_t number; char *stack; } known_threads[2];
static sem_t answer;
static volatile int asked, is_right;
static int arrivals;

static void on_stop(int s) {
    (void)s;
    int n = asked, before = errno;
    char here;
    long distance = known_threads[n].stack - &here;
    is_right = pthread_equal(pthread_self(), known_threads[n].thread) && gettid() == known_threads[n].number
        && distance > -(1 << 20) && distance < 1 << 20;
    sem_post(&answer);
    sigset_t others;
    sigfillset(&others);
    sigdelset(&others, GO);
    sigsuspend(&others);
    sem_post(&answer);
    errno = before;
}

static void on_go(int s) { (void)s; }

static int answers(void) {
    struct timespec end;
    clock_gettime(CLOCK_REALTIME, &end);
    end.tv_sec += 10;
    int r;
    do r = sem_timedwait(&answer, &end);
    while (r && errno == EINTR);
    return r == 0;
}

// The calling thread can be stopped from now on. It runs `r` meanwhile.
FN(jint, known)(JNIEnv *env, jclass k, jint n, jobject r) {
    (void)k;
    char here;
    known_threads[n].thread = pthread_self();
    known_threads[n].number = gettid();
    known_threads[n].stack = &here;
    if (!r) return 0;
    jmethodID run = (*env)->GetMethodID(env, (*env)->GetObjectClass(env, r), "run", "()V");
    // These stay in registers over the call.
    jint a = n * 3 + 4, b = n * 5 + 6;
    (*env)->CallVoidMethod(env, r, run);
    return a * 100 + b;
}

FN(jint, stop)(JNIEnv *env, jclass k, jint n) {
    (void)env;
    (void)k;
    struct sigaction action = {.sa_handler = on_stop, .sa_flags = SA_RESTART};
    sigfillset(&action.sa_mask);
    sigaction(STOP, &action, NULL);
    action.sa_handler = on_go;
    sigaction(GO, &action, NULL);
    sem_init(&answer, 0, 0);
    asked = n;
    if (pthread_kill(known_threads[n].thread, STOP)) return -1;
    return answers() ? 1 + is_right : 0;
}

FN(jint, go)(JNIEnv *env, jclass k, jint n) {
    (void)env;
    (void)k;
    return !pthread_kill(known_threads[n].thread, GO) && answers();
}

FN(jint, arrive)(JNIEnv *env, jclass k, jint count) {
    (void)env;
    (void)k;
    return __atomic_add_fetch(&arrivals, count, __ATOMIC_SEQ_CST);
}

static jint twice(JNIEnv *env, jclass k, jint v) { (void)env; (void)k; return v * 2; }

FN(jint, install)(JNIEnv *env, jclass k) {
    JNINativeMethod m[] = {{"registered", "(I)I", (void *)twice}};
    int r = (*env)->RegisterNatives(env, k, m, 1);
    JNINativeMethod wrong[] = {{"registered", "(J)I", (void *)twice}};
    int bad = (*env)->RegisterNatives(env, k, wrong, 1);
    (*env)->ExceptionClear(env);
    return r * 10 + (bad != 0);
}

// Java and native code call each other.
FN(jint, depth)(JNIEnv *env, jclass k, jint n) {
    return (*env)->CallStaticIntMethod(env, k, (*env)->GetStaticMethodID(env, k, "down", "(I)I"), n);
}

FN(jint, nothing)(JNIEnv *env, jclass k, jint v) { (void)env; (void)k; return v + 1; }

// `@CriticalNative`: nothing stands before the arguments.
FN(jdouble, alone)(jint a, jlong b, jfloat c, jdouble d) { return a * 1000.0 + (jdouble)(b >> 30) + c + d; }

FN(jlong, callBack)(JNIEnv *env, jclass k, jint rounds) {
    jlong sum = 0;
    for (int i = 0; i < rounds; i++) sum += (*env)->CallStaticIntMethod(env, k, same_i, i);
    return sum;
}

// Data of a thread. Its destructor sleeps, so it needs the kernel at the end of the thread.
static pthread_key_t late;
static int ends;
static void at_end(void *p) {
    usleep(1000);
    __atomic_add_fetch((int *)p, 1, __ATOMIC_SEQ_CST);
}
JNIEXPORT void keep_until_the_end(void) {
    pthread_key_create(&late, at_end);
    pthread_setspecific(late, &ends);
}
JNIEXPORT int count_ends(void) { return __atomic_load_n(&ends, __ATOMIC_SEQ_CST); }

// A function that frees objects, as libraries give one to `NativeAllocationRegistry`. Its objects are numbers.
static int freed;
JNIEXPORT void free_number(void *object) { __atomic_add_fetch(&freed, (int)(intptr_t)object, __ATOMIC_SEQ_CST); }
JNIEXPORT int count_freed(void) { return __atomic_load_n(&freed, __ATOMIC_SEQ_CST); }
