//! Pictures that move on a canvas: `AnimatedImageDrawable`.

use std::sync::Arc;

use parking_lot::Mutex;

use super::{Animation, Orientation, PictureError};
use crate::bitmap::Bitmap;
use crate::canvas::{DisplayList, LayerPaint, Live, Op, Paint, Painter};
use crate::color::{Color, ColorFilter};
use crate::geom::{IRect, Matrix, Rect};

/// The size of the frames and what is drawn over each of them.
#[derive(Clone, Debug, Default)]
pub struct Shape {
    /// The size of the whole picture. 0 is the one of the file.
    pub width: u32,
    pub height: u32,
    /// The part that is shown.
    pub crop: Option<IRect>,
    /// Drawn over every frame, in the space of the part. It can also change what the frame has drawn.
    pub overlay: Option<Arc<DisplayList>>,
}

/// How a frame is drawn. The app changes it at any time.
#[derive(Clone, Debug)]
pub struct Look {
    /// Where it is drawn. A new one has the size of its picture.
    pub bounds: Rect,
    pub alpha: f32,
    pub filter: Option<Arc<ColorFilter>>,
    pub mirrored: bool,
}

type Listener = Arc<dyn Fn() + Send + Sync>;

struct State {
    animation: Animation,
    /// The frame that is shown, and how long.
    frame: Bitmap,
    millis: u32,
    /// Its place in the file.
    at: u32,
    look: Look,
    running: bool,
    /// The next frame starts at the beginning.
    starts: bool,
    /// How often it runs after the first time. `None` is without end.
    repeats: Option<u32>,
    left: Option<u32>,
    /// When the next frame of the file is due, in milliseconds.
    due: Option<i64>,
    changed: bool,
    listener: Option<Listener>,
}

/// An animation with its place on a canvas.
pub struct Moving {
    overlay: Option<Arc<DisplayList>>,
    /// From the pixels of a frame to the part that is shown.
    placed: Matrix,
    part: Rect,
    frames: u32,
    state: Mutex<State>,
}

/// What a software canvas has to do after a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    /// The picture stands still.
    Nothing,
    /// Draw again after this number of milliseconds.
    Wait(i64),
    /// It has shown its last frame.
    Ended,
}

impl Moving {
    pub fn new(bytes: &[u8], shape: Shape) -> Result<Moving, PictureError> {
        let mut animation = Animation::new(bytes)?;
        let first = animation.next_frame().ok_or(PictureError::BadOptions("the animation has no frame"))?;
        let turn = Orientation::read(bytes);
        let own = (first.bitmap.width(), first.bitmap.height());
        let upright = if turn.swaps() { (own.1, own.0) } else { own };
        let wanted = |v: u32, own: u32| if v == 0 { own } else { v };
        let (width, height) = (wanted(shape.width, upright.0), wanted(shape.height, upright.1));
        let part = shape.crop.unwrap_or(IRect::new(0, 0, width as i32, height as i32));
        if part.is_empty() {
            return Err(PictureError::BadOptions("the part has no pixels"));
        }
        let lying = if turn.swaps() { (height, width) } else { (width, height) };
        let placed = Matrix::translate(-part.left as f32, -part.top as f32)
            .concat(&turn.matrix(width as f32, height as f32))
            .concat(&Matrix::scale(lying.0 as f32 / own.0 as f32, lying.1 as f32 / own.1 as f32));
        let part = Rect::new(0.0, 0.0, part.width() as f32, part.height() as f32);
        let look = Look { bounds: part, alpha: 1.0, filter: None, mirrored: false };
        let (repeats, frames) = (animation.repeats, animation.frames);
        let state = State {
            frame: first.bitmap,
            millis: first.millis,
            at: 0,
            animation,
            look,
            running: false,
            starts: false,
            repeats,
            left: repeats,
            due: None,
            changed: true,
            listener: None,
        };
        Ok(Moving { overlay: shape.overlay, placed, part, frames, state: Mutex::new(state) })
    }

    /// The bytes that the frames take.
    pub fn size(&self) -> usize {
        self.state.lock().frame.byte_count() * 2
    }

    pub fn look<R>(&self, f: impl FnOnce(&mut Look) -> R) -> R {
        let mut s = self.state.lock();
        s.changed = true;
        f(&mut s.look)
    }

    /// `f` runs when the last frame is shown.
    pub fn set_listener(&self, f: Option<Listener>) {
        self.state.lock().listener = f;
    }

    /// False when it runs already.
    pub fn start(&self) -> bool {
        let mut s = self.state.lock();
        let new = !s.running;
        (s.running, s.starts) = (true, s.starts || new);
        new
    }

    /// False when it did not run.
    pub fn stop(&self) -> bool {
        let mut s = self.state.lock();
        s.due = None;
        std::mem::replace(&mut s.running, false)
    }

    pub fn repeats(&self) -> Option<u32> {
        self.state.lock().repeats
    }

    pub fn set_repeats(&self, repeats: Option<u32>) {
        let mut s = self.state.lock();
        (s.repeats, s.left) = (repeats, repeats);
    }

    /// Goes on to a time. Returns whether the frame changed, and whether the animation has ended with it.
    fn go(&self, s: &mut State, now: i64) -> (bool, bool) {
        if !s.running {
            return (false, false);
        }
        if std::mem::take(&mut s.starts) {
            s.left = s.repeats;
            if let Some(first) = s.animation.rewind().ok().and_then(|()| s.animation.next_frame()) {
                (s.frame, s.millis, s.at) = (first.bitmap, first.millis, 0);
            }
            s.due = Some(now + i64::from(s.millis));
            return (true, false);
        }
        let due = *s.due.get_or_insert(now + i64::from(s.millis));
        if now < due {
            return (false, false);
        }
        let mut next = s.animation.next_frame().map(|f| (f, s.at + 1));
        if next.is_none() && s.left != Some(0) {
            s.left = s.left.map(|n| n - 1);
            next = s.animation.rewind().ok().and_then(|()| s.animation.next_frame()).map(|f| (f, 0));
        }
        let Some((next, at)) = next else {
            (s.running, s.due) = (false, None);
            return (false, true);
        };
        (s.frame, s.millis, s.at) = (next.bitmap, next.millis, at);
        if at + 1 >= self.frames && s.left == Some(0) {
            // The last frame stays, so nothing waits for its time to pass.
            (s.running, s.due) = (false, None);
            return (true, true);
        }
        // A late frame does not make the next one shorter by more than its own time.
        let next_due = due + i64::from(s.millis);
        s.due = Some(if now >= next_due { now + i64::from(s.millis) } else { next_due });
        (true, false)
    }

    /// Draws on a canvas that has no frames of its own.
    pub fn draw_now(&self, c: &mut Painter, now: i64) -> After {
        let after = {
            let mut s = self.state.lock();
            let (_, ended) = self.go(&mut s, now);
            match s.due {
                _ if ended => After::Ended,
                Some(due) if s.running => After::Wait((due - now).max(1)),
                _ => After::Nothing,
            }
        };
        self.draw(c);
        after
    }
}

impl Moving {
    /// The calls that draw the present frame.
    fn calls(&self) -> DisplayList {
        let (frame, look) = {
            let s = self.state.lock();
            (s.frame.clone(), s.look.clone())
        };
        let mut paint = Paint {
            color: Color::BLACK.with_alpha(look.alpha),
            color_filter: look.filter,
            filter_bitmap: true,
            anti_alias: false,
            ..Paint::default()
        };
        let mut calls = Vec::with_capacity(6);
        if look.mirrored {
            calls.push(Op::Concat(Matrix::scale(-1.0, 1.0).around(look.bounds.center().x, 0.0)));
        }
        let part = self.part;
        let scale = Matrix::scale(look.bounds.width() / part.width(), look.bounds.height() / part.height());
        calls.push(Op::Concat(Matrix::translate(look.bounds.left, look.bounds.top).concat(&scale)));
        calls.push(Op::ClipRect(part, false));
        if self.overlay.is_some() {
            let layer = LayerPaint {
                alpha: paint.color.a,
                color_filter: paint.color_filter.take(),
                ..LayerPaint::default()
            };
            paint.color = Color::BLACK;
            calls.push(Op::SaveLayer(Some(part), Arc::new(layer)));
        }
        calls.push(Op::BitmapMatrix(frame, self.placed, Arc::new(paint)));
        calls.extend(self.overlay.clone().map(Op::Picture));
        calls.into_iter().collect()
    }
}

impl Live for Moving {
    fn draw(&self, c: &mut Painter) {
        self.calls().play(c);
    }

    fn still(&self) -> Option<Op> {
        Some(Op::Picture(Arc::new(self.calls())))
    }

    fn advance(&self, nanos: i64, _: bool) -> bool {
        let mut s = self.state.lock();
        let (moved, ended) = self.go(&mut s, nanos / 1_000_000);
        let changed = std::mem::take(&mut s.changed) || moved;
        let listener = s.listener.clone().filter(|_| ended);
        drop(s);
        if let Some(listener) = listener {
            listener();
        }
        changed
    }

    fn is_running(&self) -> bool {
        self.state.lock().running
    }

    fn bounds(&self) -> Rect {
        self.state.lock().look.bounds
    }
}
