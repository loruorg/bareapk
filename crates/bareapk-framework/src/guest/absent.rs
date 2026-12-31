//! Libraries of the platform for what a computer does not have: MIDI devices, processors for neural networks, multimedia
//! objects of old versions. Apps link with them, and ask whether something is there. Here the answer is no.

use bareapk_native::{Thread, user};

use super::{Answer, FAILED, Guest, Library};

/// `AMEDIA_ERROR_UNKNOWN`: no Java object stands for a MIDI device.
const NO_MIDI: u64 = -10_000i64 as u64;
/// `ANEURALNETWORKS_BAD_DATA` and `ANEURALNETWORKS_UNAVAILABLE_DEVICE`.
const BAD_DATA: u64 = 4;
const NO_PROCESSOR: u64 = 9;
/// `ANEURALNETWORKS_FEATURE_LEVEL_5`, the last one that has the number of a platform.
const NEURAL_LEVEL: u64 = 31;
/// `XA_RESULT_FEATURE_UNSUPPORTED`.
const NO_OBJECTS: u64 = 12;
/// `JNI_ERR`.
const JNI_ERROR: u64 = -1i64 as u64;

const MIDI: &[&str] = &[
    "AMidiDevice_getDefaultProtocol",
    "AMidiDevice_getNumInputPorts",
    "AMidiDevice_getNumOutputPorts",
    "AMidiDevice_getType",
    "AMidiDevice_release",
    "AMidiInputPort_close",
    "AMidiInputPort_open",
    "AMidiInputPort_send",
    "AMidiInputPort_sendFlush",
    "AMidiInputPort_sendWithTimestamp",
    "AMidiOutputPort_close",
    "AMidiOutputPort_open",
    "AMidiOutputPort_receive",
];

/// The names behind `ANeuralNetworks`.
const NEURAL: &[&str] = &[
    "Burst_free",
    "Compilation_finish",
    "Compilation_free",
    "Compilation_getPreferredMemoryAlignmentForInput",
    "Compilation_getPreferredMemoryAlignmentForOutput",
    "Compilation_getPreferredMemoryPaddingForInput",
    "Compilation_getPreferredMemoryPaddingForOutput",
    "Compilation_setCaching",
    "Compilation_setPreference",
    "Compilation_setPriority",
    "Compilation_setTimeout",
    "Device_getFeatureLevel",
    "Device_getName",
    "Device_getType",
    "Device_getVersion",
    "Device_wait",
    "Event_free",
    "Event_getSyncFenceFd",
    "Event_wait",
    "Execution_burstCompute",
    "Execution_compute",
    "Execution_enableInputAndOutputPadding",
    "Execution_free",
    "Execution_getDuration",
    "Execution_getOutputOperandDimensions",
    "Execution_getOutputOperandRank",
    "Execution_setInput",
    "Execution_setInputFromMemory",
    "Execution_setLoopTimeout",
    "Execution_setMeasureTiming",
    "Execution_setOutput",
    "Execution_setOutputFromMemory",
    "Execution_setReusable",
    "Execution_setTimeout",
    "Execution_startCompute",
    "Execution_startComputeWithDependencies",
    "MemoryDesc_addInputRole",
    "MemoryDesc_addOutputRole",
    "MemoryDesc_finish",
    "MemoryDesc_free",
    "MemoryDesc_setDimensions",
    "Memory_copy",
    "Memory_free",
    "Model_addOperand",
    "Model_addOperation",
    "Model_finish",
    "Model_free",
    "Model_getSupportedOperationsForDevices",
    "Model_identifyInputsAndOutputs",
    "Model_relaxComputationFloat32toFloat16",
    "Model_setOperandSymmPerChannelQuantParams",
    "Model_setOperandValue",
    "Model_setOperandValueFromMemory",
    "Model_setOperandValueFromModel",
];
/// Those that make something. Nothing else can be called with success before one of them.
const NEURAL_MAKERS: &[&str] = &[
    "Burst_create",
    "Compilation_create",
    "Compilation_createForDevices",
    "Event_createFromSyncFenceFd",
    "Execution_create",
    "MemoryDesc_create",
    "Memory_createFromAHardwareBuffer",
    "Memory_createFromDesc",
    "Memory_createFromFd",
    "Model_create",
];

/// Functions for services of an app in machine code. Each one is reported when an app uses it.
const BINDER: &[&str] = &[
    "AIBinder_Class_define",
    "AIBinder_Class_disableInterfaceTokenHeader",
    "AIBinder_Class_getDescriptor",
    "AIBinder_Class_setOnDump",
    "AIBinder_DeathRecipient_delete",
    "AIBinder_DeathRecipient_new",
    "AIBinder_DeathRecipient_setOnUnlinked",
    "AIBinder_Weak_clone",
    "AIBinder_Weak_delete",
    "AIBinder_Weak_lt",
    "AIBinder_Weak_new",
    "AIBinder_Weak_promote",
    "AIBinder_associateClass",
    "AIBinder_debugGetRefCount",
    "AIBinder_decStrong",
    "AIBinder_dump",
    "AIBinder_fromJavaBinder",
    "AIBinder_getCallingPid",
    "AIBinder_getCallingUid",
    "AIBinder_getClass",
    "AIBinder_getExtension",
    "AIBinder_getUserData",
    "AIBinder_incStrong",
    "AIBinder_isAlive",
    "AIBinder_isHandlingTransaction",
    "AIBinder_isRemote",
    "AIBinder_linkToDeath",
    "AIBinder_lt",
    "AIBinder_new",
    "AIBinder_ping",
    "AIBinder_prepareTransaction",
    "AIBinder_setExtension",
    "AIBinder_toJavaBinder",
    "AIBinder_transact",
    "AIBinder_unlinkToDeath",
    "AParcel_appendFrom",
    "AParcel_create",
    "AParcel_delete",
    "AParcel_fromJavaParcel",
    "AParcel_getDataPosition",
    "AParcel_getDataSize",
    "AParcel_marshal",
    "AParcel_readBool",
    "AParcel_readBoolArray",
    "AParcel_readByte",
    "AParcel_readByteArray",
    "AParcel_readChar",
    "AParcel_readCharArray",
    "AParcel_readDouble",
    "AParcel_readDoubleArray",
    "AParcel_readFloat",
    "AParcel_readFloatArray",
    "AParcel_readInt32",
    "AParcel_readInt32Array",
    "AParcel_readInt64",
    "AParcel_readInt64Array",
    "AParcel_readParcelFileDescriptor",
    "AParcel_readParcelableArray",
    "AParcel_readStatusHeader",
    "AParcel_readString",
    "AParcel_readStringArray",
    "AParcel_readStrongBinder",
    "AParcel_readUint32",
    "AParcel_readUint32Array",
    "AParcel_readUint64",
    "AParcel_readUint64Array",
    "AParcel_reset",
    "AParcel_setDataPosition",
    "AParcel_unmarshal",
    "AParcel_writeBool",
    "AParcel_writeBoolArray",
    "AParcel_writeByte",
    "AParcel_writeByteArray",
    "AParcel_writeChar",
    "AParcel_writeCharArray",
    "AParcel_writeDouble",
    "AParcel_writeDoubleArray",
    "AParcel_writeFloat",
    "AParcel_writeFloatArray",
    "AParcel_writeInt32",
    "AParcel_writeInt32Array",
    "AParcel_writeInt64",
    "AParcel_writeInt64Array",
    "AParcel_writeParcelFileDescriptor",
    "AParcel_writeParcelableArray",
    "AParcel_writeStatusHeader",
    "AParcel_writeString",
    "AParcel_writeStringArray",
    "AParcel_writeStrongBinder",
    "AParcel_writeUint32",
    "AParcel_writeUint32Array",
    "AParcel_writeUint64",
    "AParcel_writeUint64Array",
    "AStatus_delete",
    "AStatus_deleteDescription",
    "AStatus_fromExceptionCode",
    "AStatus_fromExceptionCodeWithMessage",
    "AStatus_fromServiceSpecificError",
    "AStatus_fromServiceSpecificErrorWithMessage",
    "AStatus_fromStatus",
    "AStatus_getDescription",
    "AStatus_getExceptionCode",
    "AStatus_getMessage",
    "AStatus_getServiceSpecificError",
    "AStatus_getStatus",
    "AStatus_isOk",
    "AStatus_newOk",
];

/// Interfaces of OpenMAX AL, behind `XA_IID_`.
const OBJECTS: &[&str] = &[
    "ANDROIDBUFFERQUEUESOURCE",
    "AUDIODECODERCAPABILITIES",
    "AUDIOENCODER",
    "AUDIOENCODERCAPABILITIES",
    "AUDIOIODEVICECAPABILITIES",
    "CAMERA",
    "CAMERACAPABILITIES",
    "CONFIGEXTENSION",
    "DEVICEVOLUME",
    "DYNAMICINTERFACEMANAGEMENT",
    "DYNAMICSOURCE",
    "ENGINE",
    "EQUALIZER",
    "IMAGECONTROLS",
    "IMAGEDECODERCAPABILITIES",
    "IMAGEEFFECTS",
    "IMAGEENCODER",
    "IMAGEENCODERCAPABILITIES",
    "LED",
    "METADATAEXTRACTION",
    "METADATAINSERTION",
    "METADATATRAVERSAL",
    "NULL",
    "OBJECT",
    "OUTPUTMIX",
    "PLAY",
    "PLAYBACKRATE",
    "PREFETCHSTATUS",
    "RADIO",
    "RDS",
    "RECORD",
    "SEEK",
    "SNAPSHOT",
    "STREAMINFORMATION",
    "THREADSYNC",
    "VIBRA",
    "VIDEODECODERCAPABILITIES",
    "VIDEOENCODER",
    "VIDEOENCODERCAPABILITIES",
    "VIDEOPOSTPROCESSING",
    "VOLUME",
];

/// Counts nothing, and says that it went well.
fn none(_: &Guest, t: &mut Thread) -> Answer {
    Ok(if user::write(t.argument(0), 0u32).is_ok() { 0 } else { BAD_DATA })
}

/// Two fences become one. All work is done when a fence is made here, so a copy of one says the same as both.
fn merge(_: &Guest, t: &mut Thread) -> Answer {
    let copy = t.os().dup_from(t.argument(1) as i32, 0, true);
    Ok(copy.map_or(FAILED, |fd| fd as u64))
}

/// The one runtime that there is.
fn runtimes(g: &Guest, t: &mut Thread) -> Answer {
    let (list, room, count) = (t.argument(0), t.argument(1) as i32, t.argument(2));
    let jni = g.vm().and_then(|vm| crate::session::of(&vm)?.code.jni());
    let Some((_, vm)) = jni.map(|jni| jni.interfaces()).filter(|i| i.1 != 0) else { return Ok(JNI_ERROR) };
    let told = count == 0 || user::write(count, 1i32).is_ok();
    let given = room < 1 || t.write_address(list, vm).is_ok();
    Ok(if told && given { 0 } else { JNI_ERROR })
}

const DESCRIPTOR: &str = "java/io/FileDescriptor";

fn new_descriptor(g: &Guest, t: &mut Thread) -> Answer {
    Ok(g.java(t, |java| Ok(java.local(java.env.new_object(DESCRIPTOR, "()V", ())?))).unwrap_or(0))
}

fn descriptor(g: &Guest, t: &mut Thread) -> Answer {
    let handle = t.argument(1);
    let fd = g.java(t, |java| java.env.field::<i32>(java.object(handle).unwrap_or_default(), "descriptor"));
    Ok(fd.map_or(FAILED, |fd| fd as u64))
}

fn set_descriptor(g: &Guest, t: &mut Thread) -> Answer {
    let (handle, fd) = (t.argument(1), t.argument(2) as i32);
    g.java(t, |java| java.env.set_field(java.object(handle).unwrap_or_default(), "descriptor", fd));
    Ok(0)
}

pub(super) fn midi(library: Library) -> Library {
    library.functions(&[("AMidiDevice_fromJava", |_, _| Ok(NO_MIDI))]).names("", MIDI)
}

pub(super) fn neural(library: Library) -> Library {
    let library = library.functions(&[
        ("ANeuralNetworks_getDeviceCount", none),
        ("ANeuralNetworks_getDevice", |_, _| Ok(BAD_DATA)),
        ("ANeuralNetworks_getRuntimeFeatureLevel", |_, _| Ok(NEURAL_LEVEL)),
        ("ANeuralNetworks_getDefaultLoopTimeout", |_, _| Ok(2_000_000_000)),
        ("ANeuralNetworks_getMaximumLoopTimeout", |_, _| Ok(15_000_000_000)),
    ]);
    let library = NEURAL_MAKERS.iter().fold(library, |library, name| {
        library.function(&format!("ANeuralNetworks{name}"), |_, _| Ok(NO_PROCESSOR))
    });
    library.names("ANeuralNetworks", NEURAL)
}

pub(super) fn binder(library: Library) -> Library {
    library.names("", BINDER)
}

pub(super) fn fences(library: Library) -> Library {
    // No fence is still open, so there is nothing to tell about one.
    library.functions(&[
        ("sync_merge", merge),
        ("sync_file_info", |_, _| Ok(0)),
        ("sync_file_info_free", |_, _| Ok(0)),
    ])
}

pub(super) fn helper(library: Library) -> Library {
    library.functions(&[
        ("JNI_GetCreatedJavaVMs", runtimes),
        // A process has one runtime.
        ("JNI_CreateJavaVM", |_, _| Ok(JNI_ERROR)),
        ("JNI_GetDefaultJavaVMInitArgs", |_, _| Ok(JNI_ERROR)),
        ("AFileDescriptor_create", new_descriptor),
        ("AFileDescriptor_getFd", descriptor),
        ("AFileDescriptor_setFd", set_descriptor),
    ])
}

pub(super) fn objects(library: Library) -> Library {
    let library = library.functions(&[
        ("xaCreateEngine", |_, _| Ok(NO_OBJECTS)),
        ("xaQueryNumSupportedEngineInterfaces", none),
        ("xaQuerySupportedEngineInterfaces", |_, _| Ok(NO_OBJECTS)),
    ]);
    // The library would compare only what the variables point at, and nobody gets that far.
    OBJECTS.iter().fold(library, |library, name| library.pointer(&format!("XA_IID_{name}"), &[0; 16]))
}
