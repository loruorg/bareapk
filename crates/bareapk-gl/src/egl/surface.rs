//! Surfaces: windows, and memory that acts as one.

use std::sync::Arc;

use parking_lot::Mutex;

use super::config::Config;
use super::constants as egl;
use super::times::{Clock, Times};
use crate::context::DefaultFramebuffer;
use crate::device::{
    Attachment, Blit, Description, Device, Fence, Kind, Rect, Region, Target, Texture, next_target_number,
};
use crate::pixels::format::{Base, Format};

/// A finished picture of a window. Its first row is the lowest one.
#[derive(Clone)]
pub struct Frame {
    pub picture: Arc<dyn Texture>,
    pub width: u32,
    pub height: u32,
    /// Alpha has no meaning, because the app has chosen a surface without it.
    pub opaque: bool,
}

impl Frame {
    /// The pixels as red, green, blue and alpha, with the highest row first.
    pub fn pixels(&self) -> Vec<u8> {
        let row = self.width as usize * 4;
        let mut out = Vec::with_capacity(row * self.height as usize);
        self.look(&mut |bytes, stride| {
            if stride == row {
                out.extend(bytes);
            } else {
                bytes.chunks(stride.max(1)).for_each(|r| out.extend(&r[..row.min(r.len())]));
            }
        });
        out
    }

    /// Shows the same pixels where they are, with the bytes from one row to the next.
    pub fn look(&self, see: &mut dyn FnMut(&[u8], usize)) {
        self.picture.look(self.opaque, see);
    }
}

/// A window of the system: it gives a size and takes pictures.
pub trait Window: Send + Sync {
    fn size(&self) -> (u32, u32);
    /// The format that the app chose, as `ANativeWindow` counts them.
    fn set_format(&self, visual: i32);
    /// Shows a picture, with its time in nanoseconds if the app gives one. With `paced`, the call returns when the screen is
    /// ready for the next one.
    fn show(&self, frame: Frame, time: Option<i64>, paced: bool);
    /// Tells two windows apart.
    fn number(&self) -> u64;
    /// Its clock, for apps that ask when a frame was shown. None for one that does not know.
    fn clock(&self) -> Option<Clock> {
        None
    }
    /// Whether a person sees little else than this window.
    fn is_large(&self) -> bool {
        false
    }
}

pub enum Place {
    Window(Arc<dyn Window>),
    Memory,
}

pub struct Surface {
    pub config: Config,
    pub place: Place,
    device: Arc<dyn Device>,
    state: Mutex<State>,
}

/// A picture that was shown, with the number of its frame.
type Shown = (Arc<dyn Texture>, u64);

struct State {
    size: (u32, u32),
    /// None after a frame, until somebody draws again.
    target: Option<Arc<Target>>,
    /// The frame that the target started with. None when nobody knows what is in it.
    starts_with: Option<u64>,
    /// Frames that were shown.
    frames: u64,
    /// What the app has done for a frame that changes only a part.
    part: Part,
    /// The depth of the last target, for the next one.
    depth: Option<Attachment>,
    /// The next target starts with the picture that was shown last.
    repeats: bool,
    /// Pictures of this size that were shown. One that nobody holds is used again.
    ring: Vec<Shown>,
    /// The picture that was shown last.
    front: Option<Shown>,
    /// The new picture starts with the old one.
    preserve: bool,
    interval: i32,
    /// What the app says about the time of its pictures, until it says something else.
    time: Option<i64>,
    /// When the last frames were shown.
    times: Times,
    /// What the app says about the brightness of its pictures, by the number. A screen without a wider range has no use for it.
    brightness: Vec<(i32, i32)>,
    /// Work of the frames before. The app does not run far ahead of the card.
    fences: Vec<Arc<dyn Fence>>,
    gone: bool,
    /// Somebody has asked for the target since the last frame was shown, so there may be something in it.
    touched: bool,
}

/// The steps to a frame that changes only a part, in their order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
enum Part {
    #[default]
    Unknown,
    /// The app has asked how old the picture is.
    Asked,
    /// It has said which part it changes.
    Told,
}

impl State {
    /// Nothing fits any more after this.
    fn resize(&mut self, size: (u32, u32)) {
        self.size = size;
        (self.target, self.depth, self.front, self.repeats) = (None, None, None, false);
        self.starts_with = None;
        self.ring.clear();
    }
}

/// Frames that the card may still work on when the app starts the next one.
const AHEAD: usize = 2;

impl Surface {
    pub fn new(config: Config, place: Place, size: (u32, u32), device: Arc<dyn Device>) -> Self {
        let state = State {
            size,
            target: None,
            starts_with: None,
            frames: 0,
            part: Part::Unknown,
            depth: None,
            repeats: false,
            ring: Vec::new(),
            front: None,
            preserve: false,
            interval: 1,
            time: None,
            times: Times::default(),
            brightness: Vec::new(),
            fences: Vec::new(),
            gone: false,
            touched: false,
        };
        Self { config, place, device, state: Mutex::new(state) }
    }

    pub fn size(&self) -> (u32, u32) {
        let own = self.state.lock();
        match &self.place {
            // Before the first frame, a window can still get another size.
            Place::Window(w) if own.target.is_none() => w.size(),
            _ => own.size,
        }
    }

    pub fn set_preserve(&self, on: bool) {
        self.state.lock().preserve = on;
    }

    pub fn preserves(&self) -> bool {
        self.state.lock().preserve
    }

    /// How many frames ago the next picture was on the screen: 1 when it starts with the last one, and 0 when nobody knows what
    /// is in it. An app that asks draws only the parts that have changed since then.
    pub fn age(&self) -> i32 {
        let mut own = self.state.lock();
        own.part = own.part.max(Part::Asked);
        if matches!(self.place, Place::Memory) || own.gone {
            return 0;
        }
        // Several samples only stay when the app wants it.
        if self.config.samples > 1 {
            return (own.preserve && own.front.is_some()).into();
        }
        // The picture has to stay from now on.
        own.touched = true;
        self.open(&mut own);
        own.starts_with.map_or(0, |frame| (own.frames - frame + 1).try_into().unwrap_or(0))
    }

    /// The app says that it changes only a part of the next picture. False when it is not the time for that.
    pub fn change_part(&self) -> bool {
        let mut own = self.state.lock();
        let is_time = own.part == Part::Asked;
        if is_time {
            own.part = Part::Told;
        }
        is_time
    }

    pub fn set_interval(&self, interval: i32) {
        self.state.lock().interval = interval.clamp(0, 1);
    }

    pub fn set_time(&self, time: Option<i64>) {
        self.state.lock().time = time;
    }

    pub(super) fn with_times<T>(&self, f: impl FnOnce(&mut Times) -> T) -> T {
        f(&mut self.state.lock().times)
    }

    /// None for a number that says something else.
    pub(super) fn brightness(&self, what: i32) -> Option<i32> {
        let is_known =
            [egl::SMPTE2086, egl::CTA861_3].iter().any(|[first, last]| (*first..=*last).contains(&what));
        let own = self.state.lock();
        let given = own.brightness.iter().find(|(known, _)| *known == what);
        is_known.then(|| given.map_or(egl::DONT_CARE, |(_, value)| *value))
    }

    /// False for a number that says something else.
    pub(super) fn set_brightness(&self, what: i32, value: i32) -> bool {
        if self.brightness(what).is_none() {
            return false;
        }
        let all = &mut self.state.lock().brightness;
        all.retain(|(known, _)| *known != what);
        all.push((what, value));
        true
    }

    /// The number that the next frame gets.
    pub(super) fn next_frame(&self) -> u64 {
        self.state.lock().frames + 1
    }

    /// Gives up all pictures. The app has destroyed the surface.
    pub fn close(&self) {
        let mut own = self.state.lock();
        (own.target, own.depth, own.front, own.gone) = (None, None, None, true);
        own.ring.clear();
        own.fences.clear();
    }

    /// Gives up everything that the next frame does not need. What a window has after a frame is open, also its depth.
    pub fn rest(&self) {
        let mut own = self.state.lock();
        own.ring.clear();
        own.fences.clear();
        own.depth = None;
        let keeps = own.preserve && self.config.samples > 1;
        if matches!(self.place, Place::Window(_)) && !own.touched && !keeps {
            (own.target, own.starts_with) = (None, None);
        }
    }

    fn color(&self, (width, height): (u32, u32), samples: u32) -> Option<Arc<dyn Texture>> {
        let description = Description {
            kind: Kind::D2,
            format: Format::Rgba8,
            width,
            height,
            depth: 1,
            levels: 1,
            samples,
            target: true,
            storage: false,
        };
        self.device.texture(description).ok()
    }

    fn base(&self) -> Base {
        if self.config.bits[3] == 0 { Base::Rgb } else { Base::Rgba }
    }

    /// Makes the pictures for the next frame. The depth stays the same as long as the size does.
    fn build(&self, own: &mut State) -> Option<Arc<Target>> {
        let samples = if self.config.samples > 1 { self.config.samples as u32 } else { 1 };
        let (width, height) = own.size;
        if width == 0 || height == 0 {
            return None;
        }
        let whole = Attachment::first;
        let old = own.target.take();
        let known = old.as_ref().and_then(|t| t.depth.clone()).or_else(|| own.depth.take());
        let color = match &old {
            // Several samples stay with the surface. Only their sum is shown.
            Some(t) if samples > 1 => t.colors[0].clone()?.texture,
            _ if samples > 1 => self.color(own.size, samples)?,
            _ => {
                let (picture, frame) = self.next_picture(own)?;
                own.starts_with = frame;
                picture
            }
        };
        let [.., depth, stencil] = self.config.bits;
        let format = match (depth, stencil) {
            (0, 0) => None,
            (16, 0) => Some(Format::Depth16),
            (_, 0) => Some(Format::Depth32),
            _ => Some(Format::Depth32Stencil8),
        };
        let depth = match (known, format) {
            (Some(known), _) => Some(known),
            (None, None) => None,
            (None, Some(format)) => {
                let description = Description {
                    kind: Kind::D2,
                    format,
                    width,
                    height,
                    depth: 1,
                    levels: 1,
                    samples,
                    target: true,
                    storage: false,
                };
                let base = if format.has_stencil() { Base::DepthStencil } else { Base::Depth };
                Some(whole(self.device.texture(description).ok()?, base))
            }
        };
        let stencil = depth.clone().filter(|_| format.is_some_and(Format::has_stencil));
        let target = Arc::new(Target {
            colors: vec![Some(whole(color, self.base()))],
            depth,
            stencil,
            width,
            height,
            samples,
            number: next_target_number(),
        });
        own.target = Some(target.clone());
        if std::mem::take(&mut own.repeats)
            && let Some((front, frame)) = own.front.clone()
        {
            self.repeat(own, &front);
            own.starts_with = Some(frame);
        }
        Some(target)
    }

    /// A picture that is not on the screen any more with its frame, or a new one.
    fn next_picture(&self, own: &mut State) -> Option<(Arc<dyn Texture>, Option<u64>)> {
        // The ring has one name for the picture, and nobody else has one. The youngest one needs the fewest changes.
        let free = own.ring.iter().enumerate().filter(|(_, (t, _))| Arc::strong_count(t) == 1);
        if let Some((i, _)) = free.max_by_key(|(_, (_, frame))| *frame) {
            let (picture, frame) = own.ring.swap_remove(i);
            return Some((picture, Some(frame)));
        }
        Some((self.color(own.size, 1)?, None))
    }

    /// The target of the next frame, in the size that the window has now.
    fn open(&self, own: &mut State) -> Option<Arc<Target>> {
        if let Some(target) = &own.target {
            return Some(target.clone());
        }
        if let Place::Window(w) = &self.place
            && w.size() != own.size
        {
            own.resize(w.size());
        }
        self.build(own)
    }

    /// Shows the picture, and starts the next one. False when the window is gone.
    pub fn swap(&self) -> bool {
        let Place::Window(window) = &self.place else { return true };
        let (frame, number, time, paced, waits) = {
            let mut own = self.state.lock();
            if own.gone {
                return false;
            }
            // A window without a size shows nothing.
            let Some(target) = self.open(&mut own) else { return true };
            let Some(color) = target.colors[0].clone() else { return true };
            let picture = if target.samples > 1 {
                match self.next_picture(&mut own) {
                    Some((picture, _)) => {
                        self.join_samples(&target, &picture);
                        picture
                    }
                    None => return true,
                }
            } else {
                color.texture.clone()
            };
            own.touched = false;
            // Only the color can stay after a frame, and only when the app has asked for it.
            self.device.discard(&target, u8::from(target.samples > 1 && !own.preserve), true, true);
            self.device.flush_picture(window.is_large());
            own.fences.push(self.device.fence());
            let waits = if own.fences.len() > AHEAD { Some(own.fences.remove(0)) } else { None };
            let (width, height) = own.size;
            own.frames += 1;
            own.part = Part::Unknown;
            let shown = (picture.clone(), own.frames);
            let before = own.front.replace(shown);
            own.ring.extend(before);
            // The window can have another size now.
            let size = window.size();
            if size != own.size {
                own.resize(size);
            } else if target.samples <= 1 {
                // The next target comes with the next draw. Until then the screen gives the picture before this one back.
                own.depth = target.depth.clone();
                (own.target, own.starts_with, own.repeats) = (None, None, own.preserve);
            }
            let opaque = self.config.bits[3] == 0;
            (Frame { picture, width, height, opaque }, own.frames, own.time, own.interval > 0, waits)
        };
        if let Some(fence) = waits {
            fence.wait(1_000_000_000);
        }
        if let Some(clock) = window.clock() {
            self.with_times(|times| times.add(number, time, clock));
        }
        window.show(frame, time, paced);
        true
    }

    fn join_samples(&self, from: &Target, picture: &Arc<dyn Texture>) {
        let to = Target {
            colors: vec![Some(Attachment::first(picture.clone(), self.base()))],
            width: from.width,
            height: from.height,
            samples: 1,
            number: next_target_number(),
            ..Target::default()
        };
        let whole = [0, 0, from.width as i32, from.height as i32];
        self.device.blit(&Blit {
            from,
            color: 0,
            to: &to,
            source: whole,
            place: whole,
            scissor: Rect::new(0, 0, whole[2], whole[3]),
            colors: 1,
            depth: false,
            stencil: false,
            smooth: false,
        });
    }

    /// Copies the old picture into the new one.
    fn repeat(&self, own: &State, old: &Arc<dyn Texture>) {
        let Some(color) = own.target.as_ref().and_then(|t| t.colors[0].as_ref()) else { return };
        let region = Region { level: 0, at: [0; 3], size: [own.size.0, own.size.1, 1] };
        color.texture.copy(region, old, region);
    }
}

impl DefaultFramebuffer for Surface {
    fn target(&self) -> Option<Arc<Target>> {
        let mut own = self.state.lock();
        if own.gone {
            return None;
        }
        own.touched = true;
        self.open(&mut own)
    }

    fn bits(&self) -> [u8; 6] {
        self.config.bits
    }
}
