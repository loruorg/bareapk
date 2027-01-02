//! `SurfaceControl.Transaction`: changes of several layers that come on the screen together.

use std::sync::{Arc, Weak};

use bareapk_vm::{Env, Peer, Ref, Registry, Thrown};
use parking_lot::Mutex;

use super::super::graphics::animator::callback;
use super::super::graphics::hardware_buffer::{of_object as buffer_of, picture_of};
use super::super::os::parcel;
use super::surface::{Control, FLAG_HIDDEN, FLAG_SECURE, Layer, LayerState};
use crate::raw::nothing;
use crate::screen::{self, Content, Screen};
use crate::session::{Session, session};
use crate::sheet::{self, Sheet};

const CLASS: &str = "android/view/SurfaceControl";
const OBJECT: &str = "android/view/SurfaceControl$Transaction";

/// Says whether something is different after it.
type Change = Box<dyn FnOnce() -> bool + Send + Sync>;
type Tell = Arc<dyn Fn() + Send + Sync>;

/// A layer that knows what it must look like only after all changes of a transaction.
pub(crate) trait Settle: Send + Sync {
    /// Says whether something is different after it.
    fn settle(&self) -> bool;
    /// Tells one from another.
    fn number(&self) -> usize;
}

/// The buffer that a layer gets.
struct NewPicture {
    layer: Arc<Layer>,
    /// None takes the present one away.
    picture: Option<Arc<Sheet>>,
}

/// What a transaction has collected.
#[derive(Default)]
pub(crate) struct Changes {
    places: Vec<Change>,
    pictures: Vec<NewPicture>,
    unsettled: Vec<Arc<dyn Settle>>,
    /// Hear when it is done: `TransactionCommittedListener` objects, and those who wait for a buffer.
    listeners: Vec<Tell>,
}

/// Transactions that wait for a picture of a layer, each with the number of the picture.
#[derive(Default)]
pub(crate) struct Waiting(Vec<(u64, Changes)>);

/// The Rust side of a `SurfaceControl.Transaction`.
#[derive(Default)]
pub(crate) struct Transaction(Mutex<Changes>);

/// Listeners that hear of a transaction after the screen has shown it.
#[must_use]
pub(crate) struct Done(Vec<Tell>);

impl Done {
    pub fn tell(self) {
        self.0.iter().for_each(|listener| listener());
    }
}

impl NewPicture {
    fn place(self) {
        let Some(picture) = self.picture else { return self.layer.clear() };
        {
            // A control without a size of its own has that of its buffer.
            let mut state = self.layer.state.lock();
            if state.width <= 0 || state.height <= 0 {
                (state.width, state.height) = (picture.width as i32, picture.height as i32);
            }
            state.frames += 1;
        }
        self.layer.keep(Content::Memory(picture));
    }
}

impl Changes {
    fn append(&mut self, other: Changes) {
        self.places.extend(other.places);
        self.pictures.extend(other.pictures);
        other.unsettled.into_iter().for_each(|one| self.settle_later(one));
        self.listeners.extend(other.listeners);
    }

    fn settle_later(&mut self, one: Arc<dyn Settle>) {
        if !self.unsettled.iter().any(|known| known.number() == one.number()) {
            self.unsettled.push(one);
        }
    }

    /// Changes the layers. Also says whether the screen looks different. [`Screen::together`] keeps others from seeing half
    /// of it.
    pub fn place(self) -> (bool, Done) {
        let mut is_new = !self.pictures.is_empty();
        for change in self.places {
            is_new |= change();
        }
        for layer in self.unsettled {
            is_new |= layer.settle();
        }
        self.pictures.into_iter().for_each(NewPicture::place);
        (is_new, Done(self.listeners))
    }

    pub fn apply(self, screen: &Screen, session: &Session) {
        let (is_new, done) = screen.together(|| self.place());
        if is_new {
            screen.show(session);
        }
        done.tell();
    }
}

impl Waiting {
    /// Whether something waits for the picture with this number.
    pub fn needs(&self, number: u64) -> bool {
        self.0.iter().any(|(n, _)| *n <= number)
    }

    /// Those for the pictures up to `number`, as one. None when there are none.
    pub fn take(&mut self, number: u64) -> Option<Changes> {
        let due = self.0.extract_if(.., |(n, _)| *n <= number).map(|(_, changes)| changes);
        due.reduce(|mut all, next| {
            all.append(next);
            all
        })
    }
}

impl Transaction {
    pub(super) fn push(&self, change: impl FnOnce() -> bool + Send + Sync + 'static) {
        self.0.lock().places.push(Box::new(change));
    }

    pub(super) fn settle_later(&self, one: Arc<dyn Settle>) {
        self.0.lock().settle_later(one);
    }

    /// Adds somebody who hears when the changes are on the screen.
    pub fn tell(&self, listener: impl Fn() + Send + Sync + 'static) {
        self.0.lock().listeners.push(Arc::new(listener));
    }

    pub(super) fn change(
        &self,
        control: &Control,
        change: impl FnOnce(&mut LayerState) + Send + Sync + 'static,
    ) {
        let layer = control.0.clone();
        self.0.lock().places.push(Box::new(move || {
            let mut state = layer.state.lock();
            let before = state.clone();
            change(&mut state);
            before != *state
        }));
    }

    pub(super) fn order(&self, control: &Control, beside: Option<Weak<Layer>>, z: i32) {
        let layer = control.0.clone();
        self.0.lock().places.push(Box::new(move || layer.order(beside, z)));
    }

    pub fn take(&self) -> Changes {
        std::mem::take(&mut *self.0.lock())
    }

    fn apply(&self, env: &Env) {
        apply(env, self.take());
    }

    fn take_from(&self, other: &Self) {
        let changes = other.take();
        self.0.lock().append(changes);
    }
}

fn apply(env: &Env, changes: Changes) {
    let (screen, session) = (screen::of(env.vm()), session(env));
    env.blocking(|| changes.apply(&screen, &session));
}

/// Changes layers together with the picture `number` of a layer, or at once when that has come already.
pub(super) fn merge_with_picture(env: &Env, layer: Option<&Layer>, transaction: &Transaction, number: u64) {
    let changes = transaction.take();
    if let Some(layer) = layer {
        // The next picture counts first and looks for transactions then, so it finds this one.
        let mut waiting = layer.waiting.lock();
        if layer.state.lock().frames < number {
            waiting.0.push((number, changes));
            return;
        }
    }
    apply(env, changes);
}

/// Does what waits for the pictures up to `number`, because they will not come.
pub(crate) fn apply_waiting(env: &Env, layer: &Layer, number: u64) {
    let changes = layer.waiting.lock().take(number);
    if let Some(changes) = changes {
        apply(env, changes);
    }
}

/// Lets the transactions of one layer wait for the next picture of another one.
pub(super) fn move_waiting(from: &Layer, to: &Layer) {
    let Some(changes) = from.waiting.lock().take(u64::MAX) else { return };
    to.waiting.lock().0.push((0, changes));
}

/// An object of Java with what waits for the pictures up to `number`.
pub(super) fn gather(env: &Env, layer: Option<&Layer>, number: u64) -> Result<Ref, Thrown> {
    let object = env.new_object(OBJECT, "()V", ())?;
    let changes = layer.and_then(|l| l.waiting.lock().take(number));
    if let Some(changes) = changes {
        let raw = env.field::<i64>(object, "mNativeObject")?;
        let to = Peer::<Arc<Transaction>>::from_raw(env, raw);
        to.ok_or_else(|| env.throw_state("a new transaction has no native part"))?.0.lock().append(changes);
    }
    Ok(object)
}

/// The transaction of an object of Java, which the two have together.
#[cfg(feature = "code")]
pub(crate) fn of_object(env: &Env, object: Ref) -> Result<Arc<Transaction>, Thrown> {
    let raw = env.field::<i64>(object, "mNativeObject")?;
    let found = Peer::<Arc<Transaction>>::from_raw(env, raw);
    found.map(|t| Arc::clone(&t)).ok_or_else(|| env.throw_state("the transaction was closed"))
}

fn write_parcel(env: &Env, from: Peer<Arc<Transaction>>, parcel: Ref) -> Result<(), Thrown> {
    let kept = Arc::new(Transaction::default());
    kept.take_from(&from);
    parcel::of_object(env, parcel)?.write_host(kept);
    Ok(())
}

fn set_buffer(
    env: &Env,
    t: Peer<Arc<Transaction>>,
    c: Peer<Control>,
    buffer: Ref,
    _fence: i64,
    released: Ref,
) -> Result<(), Thrown> {
    let picture = match buffer.non_null() {
        Some(buffer) => Some(sheet::finished(picture_of(env, &*buffer_of(env, buffer)?)?)),
        None => None,
    };
    let mut changes = t.0.lock();
    changes.pictures.push(NewPicture { layer: c.0.clone(), picture });
    // The layer has a copy of the pixels, so the buffer is free as soon as it is shown.
    changes.listeners.extend(released.non_null().map(|released| {
        callback(env, released, |env, released| {
            const FENCE: &str = "android/hardware/SyncFence";
            let fence: Ref = env.call_static(FENCE, "createEmpty", "()Landroid/hardware/SyncFence;", ())?;
            env.call(released, "accept", "(Ljava/lang/Object;)V", (fence,))
        })
    }));
    Ok(())
}

type T = Peer<Arc<Transaction>>;
type C = Peer<Control>;

pub(super) fn register(reg: &mut Registry) {
    reg.class(CLASS)
        .method("nativeCreateTransaction", "()J", |env: &Env| {
            Peer::new(env, Arc::new(Transaction::default()))
        })
        .method("nativeGetNativeTransactionFinalizer", "()J", |env: &Env| {
            Peer::<Arc<Transaction>>::finalizer(env)
        })
        .method("nativeApplyTransaction", "(JZ)V", |env: &Env, t: T, _: bool| t.apply(env))
        .method("nativeClearTransaction", "(J)V", |_: &Env, t: T| drop(t.take()))
        .method("nativeMergeTransaction", "(JJ)V", |_: &Env, t: T, other: T| t.take_from(&other))
        .method("nativeWriteTransactionToParcel", "(JLandroid/os/Parcel;)V", write_parcel)
        .method("nativeReadTransactionFromParcel", "(Landroid/os/Parcel;)J", |env: &Env, parcel: Ref| {
            let new = Transaction::default();
            if let Some(kept) = parcel::of_object(env, parcel)?.read_host::<Transaction>() {
                new.take_from(&kept);
            }
            Ok::<i64, Thrown>(Peer::new(env, Arc::new(new)).raw())
        })
        .method(
            "nativeAddTransactionCommittedListener",
            "(JLandroid/view/SurfaceControl$TransactionCommittedListener;)V",
            |env: &Env, t: T, listener: Ref| {
                let tell = callback(env, listener, |env, listener| {
                    env.call(listener, "onTransactionCommitted", "()V", ())
                });
                t.0.lock().listeners.push(tell);
            },
        )
        .method("nativeGetTransactionId", "(J)J", |_: &Env, t: T| t.raw())
        .method("nativeSetLayer", "(JJI)V", |_: &Env, t: T, c: C, z: i32| t.order(&c, None, z))
        .method("nativeSetRelativeLayer", "(JJJI)V", |_: &Env, t: T, c: C, beside: C, z: i32| {
            t.order(&c, Some(Arc::downgrade(&beside.0)), z);
        })
        .method("nativeSetPosition", "(JJFF)V", |_: &Env, t: T, c: C, x: f32, y: f32| {
            t.change(&c, move |s| (s.x, s.y) = (x, y));
        })
        .method("nativeSetScale", "(JJFF)V", |_: &Env, t: T, c: C, x: f32, y: f32| {
            t.change(&c, move |s| s.scale = (x, y));
        })
        // The screen turns nothing, so only the numbers for the size count.
        .method("nativeSetMatrix", "(JJFFFF)V", |_: &Env, t: T, c: C, x: f32, _: f32, _: f32, y: f32| {
            t.change(&c, move |s| s.scale = (x, y));
        })
        .method("nativeSetAlpha", "(JJF)V", |_: &Env, t: T, c: C, alpha: f32| {
            t.change(&c, move |s| s.alpha = alpha);
        })
        .method("nativeSetFlags", "(JJII)V", |_: &Env, t: T, c: C, flags: i32, mask: i32| {
            t.change(&c, move |s| {
                if mask & FLAG_HIDDEN != 0 {
                    s.visible = flags & FLAG_HIDDEN == 0;
                }
                if mask & FLAG_SECURE != 0 {
                    s.is_secure = flags & FLAG_SECURE != 0;
                }
            });
        })
        .method(
            "nativeSetWindowCrop",
            "(JJIIII)V",
            |_: &Env, t: T, c: C, l: i32, top: i32, r: i32, b: i32| {
                t.change(&c, move |s| {
                    if r > l && b > top {
                        (s.width, s.height) = (r - l, b - top);
                    }
                });
            },
        )
        .method("nativeReparent", "(JJJ)V", |_: &Env, t: T, c: C, parent: Option<C>| {
            let (layer, parent) = (c.0.clone(), parent.map(|p| p.0.clone()));
            t.0.lock().places.push(Box::new(move || layer.set_parent(parent)));
        })
        .method(
            "nativeSetBuffer",
            "(JJLandroid/hardware/HardwareBuffer;JLjava/util/function/Consumer;)V",
            set_buffer,
        )
        .method("nativeUnsetBuffer", "(JJ)V", |_: &Env, t: T, c: C| {
            t.0.lock().pictures.push(NewPicture { layer: c.0.clone(), picture: None });
        });
    // Effects of a compositor that the screen of a session does not have.
    nothing(
        reg,
        CLASS,
        &[
            ("nativeSetGeometry", "(JJLandroid/graphics/Rect;Landroid/graphics/Rect;J)V"),
            ("nativeSetCornerRadius", "(JJF)V"),
            ("nativeSetBackgroundBlurRadius", "(JJI)V"),
            ("nativeSetBlurRegions", "(JJ[[FI)V"),
            ("nativeSetShadowRadius", "(JJF)V"),
            ("nativeSetStretchEffect", "(JJFFFFFFFFFF)V"),
            ("nativeSetTransparentRegionHint", "(JJLandroid/graphics/Region;)V"),
            ("nativeSetTrustedOverlay", "(JJZ)V"),
            ("nativeSetMetadata", "(JJILandroid/os/Parcel;)V"),
            ("nativeSetFrameRate", "(JJFII)V"),
            ("nativeSetDefaultFrameRateCompatibility", "(JJI)V"),
            ("nativeSetFrameRateSelectionPriority", "(JJI)V"),
            ("nativeSetFrameTimelineVsync", "(JJ)V"),
            ("nativeSetInputWindowInfo", "(JJLandroid/view/InputWindowHandle;)V"),
            ("nativeSetFocusedWindow", "(JLandroid/os/IBinder;Ljava/lang/String;I)V"),
            ("nativeSetColor", "(JJ[F)V"),
            ("nativeSetColorSpaceAgnostic", "(JJZ)V"),
            ("nativeSetDataSpace", "(JJI)V"),
            ("nativeSetDimmingEnabled", "(JJZ)V"),
            ("nativeSetDropInputMode", "(JJI)V"),
            ("nativeSetExtendedRangeBrightness", "(JJFF)V"),
            ("nativeSetCachingHint", "(JJI)V"),
            ("nativeSetBufferTransform", "(JJI)V"),
            ("nativeSetDamageRegion", "(JJLandroid/graphics/Region;)V"),
            ("nativeSetDestinationFrame", "(JJIIII)V"),
            ("nativeSetFixedTransformHint", "(JJI)V"),
            ("nativeSetLayerStack", "(JJI)V"),
            ("nativeSetAnimationTransaction", "(J)V"),
            ("nativeSetEarlyWakeupStart", "(J)V"),
            ("nativeSetEarlyWakeupEnd", "(J)V"),
            ("nativeRemoveCurrentInputFocus", "(JI)V"),
            ("nativeAddJankDataListener", "(JJ)V"),
            ("nativeSanitize", "(JII)V"),
            ("nativeSetColorTransform", "(JJ[F[F)V"),
            ("nativeAddWindowInfosReportedListener", "(JLjava/lang/Runnable;)V"),
        ],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_wait_for_their_picture() {
        let layer = Layer::sample(1, 0, None, None);
        let to = |x: f32| {
            let t = Transaction::default();
            t.change(&Control(layer.clone()), move |s| s.x = x);
            t.take()
        };
        let mut waiting = Waiting(vec![(1, to(5.0)), (3, to(9.0)), (2, to(7.0))]);
        assert!(waiting.take(0).is_none());
        let (is_new, done) = waiting.take(2).unwrap().place();
        assert_eq!((is_new, layer.state.lock().x, waiting.0.len()), (true, 7.0, 1));
        done.tell();
        assert!(!to(7.0).place().0, "nothing is different");
        assert!(waiting.take(3).unwrap().place().0);
        assert!(waiting.take(u64::MAX).is_none());
    }

    #[test]
    fn a_buffer_comes_with_its_transaction() {
        let layer = Layer::sample(1, 0, None, None);
        layer.clear();
        layer.state.lock().width = 0;
        let heard = Arc::new(Mutex::new(0));
        let own = heard.clone();
        let changes = Changes {
            pictures: vec![NewPicture { layer: layer.clone(), picture: Some(Arc::new(Sheet::new(3, 2))) }],
            listeners: vec![Arc::new(move || *own.lock() += 1)],
            ..Changes::default()
        };
        let (is_new, done) = changes.place();
        assert!(is_new && layer.content().is_some());
        assert_eq!((layer.state.lock().width, *heard.lock()), (3, 0));
        done.tell();
        assert_eq!(*heard.lock(), 1);
    }
}
