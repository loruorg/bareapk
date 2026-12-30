//! `Gainmap`: how much brighter the parts of a picture get on a target that can show it.

use std::sync::Arc;

use bareapk_gfx::gain::{GainInfo, GainMap};
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};

use super::bitmap::{self, NewBitmap};
use crate::natives::os::parcel;

/// A gain map. Java objects and bitmaps share it.
pub(super) struct GainmapPeer(Arc<GainMap>);

/// One of the numbers that a map has for red, green and blue.
type Channel = fn(&mut GainInfo) -> &mut [f32; 3];

type G = Peer<GainmapPeer>;

impl GainmapPeer {
    pub fn get(&self) -> Arc<GainMap> {
        self.0.clone()
    }
}

/// `hardware` is the one of the bitmap that has the map.
pub(super) fn new_object(env: &Env, map: &Arc<GainMap>, hardware: bool) -> Result<Ref, Thrown> {
    let how = NewBitmap { hardware, ..NewBitmap::default() };
    let bitmap = map.bitmap().map_or(Ok(Ref::NULL), |b| bitmap::new_object(env, b, how))?;
    let peer = Peer::new(env, GainmapPeer(map.clone()));
    env.new_object("android/graphics/Gainmap", "(Landroid/graphics/Bitmap;J)V", (bitmap, peer.raw()))
}

fn getter(channel: Channel) -> impl Fn(&Env, G, Ref) -> Result<(), Thrown> {
    move |env, g, to| {
        let mut info = g.0.info();
        env.array_range::<f32>(to, 0, 3)?.write(0, channel(&mut info));
        Ok(())
    }
}

fn setter(channel: Channel) -> impl Fn(&Env, G, f32, f32, f32) {
    move |_, g, red, green, blue| g.0.change(|i| *channel(i) = [red, green, blue])
}

fn write_parcel(env: &Env, g: G, to: Ref) -> Result<(), Thrown> {
    let i = g.0.info();
    let parcel = parcel::of_object(env, to)?;
    let channels = [i.ratio_min, i.ratio_max, i.gamma, i.epsilon_sdr, i.epsilon_hdr];
    channels.iter().flatten().chain(&[i.display_sdr, i.display_hdr]).for_each(|v| parcel.write_f32(*v));
    Ok(())
}

fn read_parcel(env: &Env, g: G, from: Ref) -> Result<(), Thrown> {
    let parcel = parcel::of_object(env, from)?;
    let three = || std::array::from_fn(|_| parcel.read_f32());
    let info = GainInfo {
        ratio_min: three(),
        ratio_max: three(),
        gamma: three(),
        epsilon_sdr: three(),
        epsilon_hdr: three(),
        display_sdr: parcel.read_f32(),
        display_hdr: parcel.read_f32(),
    };
    g.0.change(|i| *i = info);
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    let new = |env: &Env, info: GainInfo| Peer::new(env, GainmapPeer(Arc::new(GainMap::new(None, info))));
    let mut class = reg.class("android/graphics/Gainmap");
    class
        .method("nGetFinalizer", "()J", |env: &Env| Peer::<GainmapPeer>::finalizer(env))
        .method("nCreateEmpty", "()J", move |env: &Env| new(env, GainInfo::default()))
        .method("nCreateCopy", "(J)J", move |env: &Env, from: Option<G>| {
            new(env, from.map(|g| g.0.info()).unwrap_or_default())
        })
        .method("nSetBitmap", "(JLandroid/graphics/Bitmap;)V", |env: &Env, g: G, from: Ref| {
            g.0.set_bitmap(bitmap::of_object(env, from)?.get());
            Ok::<(), Thrown>(())
        })
        .method("nGetRatioMin", "(J[F)V", getter(|i| &mut i.ratio_min))
        .method("nSetRatioMin", "(JFFF)V", setter(|i| &mut i.ratio_min))
        .method("nGetRatioMax", "(J[F)V", getter(|i| &mut i.ratio_max))
        .method("nSetRatioMax", "(JFFF)V", setter(|i| &mut i.ratio_max))
        .method("nGetGamma", "(J[F)V", getter(|i| &mut i.gamma))
        .method("nSetGamma", "(JFFF)V", setter(|i| &mut i.gamma))
        .method("nGetEpsilonSdr", "(J[F)V", getter(|i| &mut i.epsilon_sdr))
        .method("nSetEpsilonSdr", "(JFFF)V", setter(|i| &mut i.epsilon_sdr))
        .method("nGetEpsilonHdr", "(J[F)V", getter(|i| &mut i.epsilon_hdr))
        .method("nSetEpsilonHdr", "(JFFF)V", setter(|i| &mut i.epsilon_hdr))
        .method("nGetDisplayRatioSdr", "(J)F", |_: &Env, g: G| g.0.info().display_sdr)
        .method("nSetDisplayRatioSdr", "(JF)V", |_: &Env, g: G, v: f32| g.0.change(|i| i.display_sdr = v))
        .method("nGetDisplayRatioHdr", "(J)F", |_: &Env, g: G| g.0.info().display_hdr)
        .method("nSetDisplayRatioHdr", "(JF)V", |_: &Env, g: G, v: f32| g.0.change(|i| i.display_hdr = v))
        .method("nWriteGainmapToParcel", "(JLandroid/os/Parcel;)V", write_parcel)
        .method("nReadGainmapFromParcel", "(JLandroid/os/Parcel;)V", read_parcel);
}
