//! `MediaCodecList`: the decoders and encoders of the device. There are none yet, and the list says so, because apps and
//! `ImageDecoder` ask it which files they can show.

use bareapk_vm::{Env, Ref, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/media/MediaCodecList")
        .method("native_init", "()V", |_: &Env| {})
        .method("native_getCodecCount", "()I", |env: &Env| {
            env.vm().note_missing("decoders and encoders for android.media.MediaCodec");
            0
        })
        .method("native_getGlobalSettings", "()Ljava/util/Map;", |env: &Env| {
            env.new_object("java/util/HashMap", "()V", ()) as Result<Ref, Thrown>
        });
}
