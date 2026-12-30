//! `Gainmap`: how much brighter the parts of a picture get on a screen that can show it. Screens here show the plain
//! picture, so the numbers are only kept for the app.

use std::sync::Arc;

use bareapk_gfx::bitmap::Bitmap;
use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::bitmap::{self, NewBitmap};
use crate::natives::os::parcel;

/// A gain map with its bitmap. Java objects and bitmaps share it.
pub(crate) struct Gainmap(Mutex<State>);

pub(super) struct GainmapPeer(Arc<Gainmap>);

#[derive(Clone)]
struct State {
    bitmap: Option<Bitmap>,
    /// Smallest and largest ratio, gamma, and the two offsets, each for red, green and blue.
    channels: [[f32; 3]; 5],
    /// The ratios of the screen where the map begins to work and where it works in full.
    screens: [f32; 2],
}

impl Default for State {
    fn default() -> Self {
        let channels = [[1.0; 3], [2.0; 3], [1.0; 3], [0.0; 3], [0.0; 3]];
        Self { bitmap: None, channels, screens: [1.0, 2.0] }
    }
}

const MIN: usize = 0;
const MAX: usize = 1;
const GAMMA: usize = 2;
const SDR: usize = 3;
const HDR: usize = 4;

type G = Peer<GainmapPeer>;

impl GainmapPeer {
    pub fn get(&self) -> Arc<Gainmap> {
        self.0.clone()
    }
}

fn new(env: &Env, state: State) -> G {
    Peer::new(env, GainmapPeer(Arc::new(Gainmap(Mutex::new(state)))))
}

pub(super) fn new_object(env: &Env, gainmap: &Arc<Gainmap>) -> Result<Ref, Thrown> {
    let bitmap = gainmap.0.lock().bitmap.clone();
    let bitmap = bitmap.map_or(Ok(Ref::NULL), |b| bitmap::new_object(env, b, NewBitmap::default()))?;
    let peer = Peer::new(env, GainmapPeer(gainmap.clone()));
    env.new_object("android/graphics/Gainmap", "(Landroid/graphics/Bitmap;J)V", (bitmap, peer.raw()))
}

fn get<const WHICH: usize>(env: &Env, g: G, to: Ref) -> Result<(), Thrown> {
    let values = g.0.0.lock().channels[WHICH];
    env.array_range::<f32>(to, 0, 3)?.write(0, &values);
    Ok(())
}

fn set<const WHICH: usize>(_: &Env, g: G, red: f32, green: f32, blue: f32) {
    g.0.0.lock().channels[WHICH] = [red, green, blue];
}

fn write_parcel(env: &Env, g: G, to: Ref) -> Result<(), Thrown> {
    let state = g.0.0.lock().clone();
    let parcel = parcel::of_object(env, to)?;
    state.channels.iter().flatten().chain(&state.screens).for_each(|v| parcel.write_f32(*v));
    Ok(())
}

fn read_parcel(env: &Env, g: G, from: Ref) -> Result<(), Thrown> {
    let parcel = parcel::of_object(env, from)?;
    let mut state = g.0.0.lock();
    let State { channels, screens, .. } = &mut *state;
    channels.iter_mut().flatten().chain(screens).for_each(|v| *v = parcel.read_f32());
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/graphics/Gainmap")
        .method("nGetFinalizer", "()J", |env: &Env| Peer::<GainmapPeer>::finalizer(env))
        .method("nCreateEmpty", "()J", |env: &Env| new(env, State::default()))
        .method("nCreateCopy", "(J)J", |env: &Env, from: Option<G>| {
            let state = from.map(|g| g.0.0.lock().clone()).unwrap_or_default();
            new(env, State { bitmap: None, ..state })
        })
        .method("nSetBitmap", "(JLandroid/graphics/Bitmap;)V", |env: &Env, g: G, from: Ref| {
            let bitmap = bitmap::of_object(env, from)?.get();
            g.0.0.lock().bitmap = bitmap;
            Ok::<(), Thrown>(())
        })
        .method("nGetRatioMin", "(J[F)V", get::<MIN>)
        .method("nSetRatioMin", "(JFFF)V", set::<MIN>)
        .method("nGetRatioMax", "(J[F)V", get::<MAX>)
        .method("nSetRatioMax", "(JFFF)V", set::<MAX>)
        .method("nGetGamma", "(J[F)V", get::<GAMMA>)
        .method("nSetGamma", "(JFFF)V", set::<GAMMA>)
        .method("nGetEpsilonSdr", "(J[F)V", get::<SDR>)
        .method("nSetEpsilonSdr", "(JFFF)V", set::<SDR>)
        .method("nGetEpsilonHdr", "(J[F)V", get::<HDR>)
        .method("nSetEpsilonHdr", "(JFFF)V", set::<HDR>)
        .method("nGetDisplayRatioSdr", "(J)F", |_: &Env, g: G| g.0.0.lock().screens[0])
        .method("nSetDisplayRatioSdr", "(JF)V", |_: &Env, g: G, v: f32| g.0.0.lock().screens[0] = v)
        .method("nGetDisplayRatioHdr", "(J)F", |_: &Env, g: G| g.0.0.lock().screens[1])
        .method("nSetDisplayRatioHdr", "(JF)V", |_: &Env, g: G, v: f32| g.0.0.lock().screens[1] = v)
        .method("nWriteGainmapToParcel", "(JLandroid/os/Parcel;)V", write_parcel)
        .method("nReadGainmapFromParcel", "(JLandroid/os/Parcel;)V", read_parcel);
}
