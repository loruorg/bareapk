//! Pictures that move on a canvas: `AnimatedImageDrawable`.

use std::sync::Arc;

use parking_lot::Mutex;

use super::{Animation, Orientation, PictureError, redraw};
use crate::bitmap::Bitmap;
use crate::canvas::{DisplayList, Live, Paint, Painter, Surface};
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
    /// Drawn over every frame, in the space of the part.
    pub overlay: Option<Arc<DisplayList>>,
}

/// How a frame is drawn. The app changes it at any time.
#[derive(Clone, Debug)]
pub struct Look {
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
    shape: Shape,
    turn: Orientation,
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
        let repeats = animation.repeats;
        let look = Look { bounds: Rect::EMPTY, alpha: 1.0, filter: None, mirrored: false };
        let state = State {
            frame: first.bitmap,
            millis: first.millis,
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
        let made = Moving { shape, turn, state: Mutex::new(state) };
        {
            let mut s = made.state.lock();
            s.frame = made.shaped(&s.frame).ok_or(PictureError::BadOptions("the part has no pixels"))?;
        }
        Ok(made)
    }

    /// A frame of the file as it is shown.
    fn shaped(&self, frame: &Bitmap) -> Option<Bitmap> {
        let own = (frame.width(), frame.height());
        let (width, height) = if self.turn.swaps() { (own.1, own.0) } else { own };
        let wanted = |v: u32, own: u32| if v == 0 { own } else { v };
        let (width, height) = (wanted(self.shape.width, width), wanted(self.shape.height, height));
        let whole = IRect::new(0, 0, width as i32, height as i32);
        let part = self.shape.crop.unwrap_or(whole);
        let mut out = frame.clone();
        if (width, height) != own || part != whole || !self.turn.is_upright() {
            let lying = if self.turn.swaps() { (height, width) } else { (width, height) };
            let m = Matrix::translate(-part.left as f32, -part.top as f32)
                .concat(&self.turn.matrix(width as f32, height as f32))
                .concat(&Matrix::scale(lying.0 as f32 / own.0 as f32, lying.1 as f32 / own.1 as f32));
            out = redraw(frame, &m, part.width().max(0) as u32, part.height().max(0) as u32)?;
        }
        if let Some(overlay) = &self.shape.overlay {
            Surface::new(&out).draw(|c| overlay.play(c));
        }
        Some(out)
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

    /// `f` runs when the last frame was shown.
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
            let first = s.animation.rewind().ok().and_then(|()| s.animation.next_frame());
            if let Some(first) = first
                && let Some(shaped) = self.shaped(&first.bitmap)
            {
                (s.frame, s.millis) = (shaped, first.millis);
            }
            s.due = Some(now + i64::from(s.millis));
            return (true, false);
        }
        let due = *s.due.get_or_insert(now + i64::from(s.millis));
        if now < due {
            return (false, false);
        }
        let mut next = s.animation.next_frame();
        if next.is_none() && s.left != Some(0) {
            s.left = s.left.map(|n| n - 1);
            next = s.animation.rewind().ok().and_then(|()| s.animation.next_frame());
        }
        let Some(next) = next else {
            (s.running, s.due) = (false, None);
            return (false, true);
        };
        if let Some(shaped) = self.shaped(&next.bitmap) {
            (s.frame, s.millis) = (shaped, next.millis);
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

impl Live for Moving {
    fn draw(&self, c: &mut Painter) {
        let (frame, look) = {
            let s = self.state.lock();
            (s.frame.clone(), s.look.clone())
        };
        let paint = Paint {
            color: Color::BLACK.with_alpha(look.alpha),
            color_filter: look.filter,
            filter_bitmap: true,
            anti_alias: false,
            ..Paint::default()
        };
        let own = frame.info().bounds().to_rect();
        let count = c.save();
        if look.mirrored {
            c.concat(&Matrix::scale(-1.0, 1.0).around(look.bounds.center().x, 0.0));
        }
        c.draw_bitmap_rect(&frame, &own, &look.bounds, &paint);
        c.restore_to_count(count);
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
