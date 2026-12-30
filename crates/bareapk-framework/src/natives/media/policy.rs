//! `android.media.audiopolicy`: rules of a phone maker for streams and devices.

use bareapk_vm::Registry;

use crate::raw::nothing;

pub(super) fn register(reg: &mut Registry) {
    // With empty lists the platform falls back to its fixed rules for the old stream types.
    const LIST: &str = "(Ljava/util/ArrayList;)I";
    let strategies = [("native_list_audio_product_strategies", LIST)];
    nothing(reg, "android/media/audiopolicy/AudioProductStrategy", &strategies);
    nothing(reg, "android/media/audiopolicy/AudioVolumeGroup", &[("native_list_audio_volume_groups", LIST)]);
}
