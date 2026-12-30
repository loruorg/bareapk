//! `android.hardware.SystemSensorManager`. A computer has none of the sensors of a phone, and the list says so.

use bareapk_vm::{Env, Ref, Registry};

use crate::raw::nothing;

pub(super) fn register(reg: &mut Registry) {
    const MANAGER: &str = "android/hardware/SystemSensorManager";
    nothing(
        reg,
        MANAGER,
        &[
            ("nativeClassInit", "()V"),
            // `false` ends the list at its first element.
            ("nativeGetSensorAtIndex", "(JLandroid/hardware/Sensor;I)Z"),
            ("nativeGetDynamicSensors", "(JLjava/util/List;)V"),
            ("nativeGetRuntimeSensors", "(JILjava/util/List;)V"),
            ("nativeIsDataInjectionEnabled", "(J)Z"),
            ("nativeDestroyDirectChannel", "(JI)V"),
            ("nativeSetOperationParameter", "(JII[F[I)I"),
        ],
    );
    reg.class(MANAGER).method("nativeCreate", "(Ljava/lang/String;)J", |_: &Env, _package: Ref| 1i64);
}
