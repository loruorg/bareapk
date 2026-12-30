//! Fingers, links and found words on a page of the small engine.

use std::time::{Duration, Instant};

use super::{Switch, Touch};
use crate::fling::Fling;
use crate::page::*;
use crate::url;

/// Pixels that a finger may move before it is no tap.
const SLOP: f32 = 8.0;

/// How long a finger rests until it means more than a tap.
const LONG: Duration = Duration::from_millis(500);

impl Switch {
    pub(super) fn place_of(&self, name: &str) -> Option<f32> {
        let mut state = self.state.lock();
        let now = state.now.as_mut()?;
        let name = url::decode_percent(name.as_bytes()).and_then(|n| String::from_utf8(n).ok());
        now.source.clone().place_of(&mut now.drawn, name.as_deref()?)
    }

    /// Shows another part of the page. False when it is at that end already.
    pub(super) fn move_to(&self, y: i32) -> bool {
        let (now, old) = {
            let mut state = self.state.lock();
            let height = state.now.as_ref().map_or(0.0, |n| n.drawn.height).ceil() as i32;
            let end = (height - state.size.height as i32).max(0);
            let y = y.clamp(0, end);
            let old = std::mem::replace(&mut state.scroll, y);
            let current = state.current;
            if let Some(past) = state.past.get_mut(current) {
                past.scroll = y;
            }
            (y, old)
        };
        if now != old {
            self.client.event(Event::Scrolled { x: 0, y: now });
        }
        now != old
    }

    pub(super) fn touch(&self, action: TouchAction, fingers: &[Finger]) {
        let density = self.state.lock().size.density.max(0.1);
        match action {
            TouchAction::Down if fingers.len() == 1 => {
                let f = fingers[0];
                let mut state = self.state.lock();
                let was_flying = state.fling.take().is_some();
                state.touch = Touch {
                    start: (!was_flying).then_some((f.x, f.y)),
                    last: f.y,
                    is_moving: was_flying,
                    track: vec![(Instant::now(), f.y)],
                };
            }
            // Two fingers zoom, and this engine draws at one scale only.
            TouchAction::Down => self.state.lock().touch = Touch::default(),
            TouchAction::Move => {
                let Some(f) = fingers.first().copied() else { return };
                let to = {
                    let mut state = self.state.lock();
                    let scroll = state.scroll;
                    let touch = &mut state.touch;
                    if touch.track.is_empty() {
                        return;
                    }
                    if let Some((x, y)) = touch.start.filter(|_| !touch.is_moving) {
                        if (f.y - y).abs() < SLOP * density && (f.x - x).abs() < SLOP * density {
                            return;
                        }
                        touch.is_moving = true;
                        touch.last = f.y;
                    }
                    let to = scroll + (touch.last - f.y).round() as i32;
                    touch.last = f.y;
                    touch.track.push((Instant::now(), f.y));
                    if touch.track.len() > 8 {
                        touch.track.remove(0);
                    }
                    to
                };
                self.move_to(to);
            }
            TouchAction::Up => {
                let touch = std::mem::take(&mut self.state.lock().touch);
                if touch.is_moving {
                    let speed = speed_of(&touch.track);
                    return self.fling(-speed, density);
                }
                let is_short = touch.track.first().is_some_and(|(start, _)| start.elapsed() < LONG);
                if let Some((x, y)) = touch.start.filter(|_| is_short) {
                    self.run(move |me| me.tap(x, y));
                }
            }
            TouchAction::Cancel => self.state.lock().touch = Touch::default(),
        }
    }

    pub(super) fn fling(&self, speed: f32, density: f32) {
        let Some(fling) = Fling::new(speed, density) else { return };
        {
            let mut state = self.state.lock();
            state.fling = Some(fling.from(state.scroll));
        }
        self.step();
    }

    /// Moves a page that flies on, one picture after the other.
    pub(super) fn step(&self) {
        const PICTURE: Duration = Duration::from_millis(16);
        let to = self.state.lock().fling.as_ref().map(Fling::now);
        let Some((y, is_over)) = to else { return };
        let moved = self.move_to(y);
        if is_over || !moved && y != self.state.lock().scroll {
            self.state.lock().fling = None;
            return;
        }
        let me = self.me.clone();
        self.engines.worker.run_at(Instant::now() + PICTURE, move || {
            if let Some(me) = me.upgrade() {
                me.step();
            }
        });
    }

    pub(super) fn hit_at(&self, x: f32, y: f32) -> crate::small::Hit {
        let mut state = self.state.lock();
        let scroll = state.scroll as f32;
        match &mut state.now {
            Some(now) => now.source.clone().hit(&mut now.drawn, x, y + scroll),
            None => Default::default(),
        }
    }

    pub(super) fn tap(&self, x: f32, y: f32) {
        let hit = self.hit_at(x, y);
        if hit.is_field {
            // The browser has everything for typing. It gets the same tap.
            let finger = Finger { id: 0, x, y, pressure: 1.0 };
            return self.in_browser("a person uses a field", move |page| {
                page.input(Input::Touch { action: TouchAction::Down, fingers: vec![finger] });
                page.input(Input::Touch { action: TouchAction::Up, fingers: Vec::new() });
            });
        }
        if let Some(link) = hit.link {
            self.follow(link);
        }
    }

    /// Goes where a link leads, if the embedder does not take care of it.
    pub(super) fn follow(&self, link: String) {
        let here = self.state.lock().now.as_ref().map(|n| n.address.clone()).unwrap_or_default();
        let (page, name) = url::split_fragment(&link);
        if let Some(name) = name
            && page == url::split_fragment(&here).0
        {
            if let Some(y) = self.place_of(name) {
                self.move_to(y as i32);
            }
            self.client.event(Event::Visited { url: link.clone(), is_reload: false });
            return self.client.event(Event::Finished { url: link });
        }
        let request = Request {
            url: link.clone(),
            method: "GET".into(),
            is_main_frame: true,
            is_document: true,
            has_gesture: true,
            ..Request::default()
        };
        let me = self.me.clone();
        self.client.takes_over(
            request,
            Box::new(move |is_taken| {
                if let Some(me) = me.upgrade().filter(|_| !is_taken) {
                    me.load(Load::Url { url: link, headers: Headers::new() });
                }
            }),
        );
    }

    pub(super) fn mark(&self, current: usize) {
        let (place, count) = {
            let mut state = self.state.lock();
            state.current_word = current;
            let Some(now) = &mut state.now else { return };
            let source = now.source.clone();
            source.mark(&mut now.drawn, current);
            (source.place_of_match(&mut now.drawn, current), now.drawn.found())
        };
        if let Some(y) = place {
            let half = self.state.lock().size.height as f32 / 2.0;
            self.move_to((y - half) as i32);
        }
        self.client.redraw();
        self.client.event(Event::Found { current: current as u32, count: count as u32, is_done: true });
    }
}

/// Speed of a finger in pixels per second, from its last movements.
fn speed_of(track: &[(Instant, f32)]) -> f32 {
    const RECENT: Duration = Duration::from_millis(100);
    let Some((end, last)) = track.last() else { return 0.0 };
    let Some((start, first)) = track.iter().find(|(t, _)| end.duration_since(*t) <= RECENT) else {
        return 0.0;
    };
    let time = end.duration_since(*start).as_secs_f32();
    // A finger that rested before it left throws nothing.
    if time < 0.005 || end.elapsed() > RECENT { 0.0 } else { (last - first) / time }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingers_that_rest_throw_nothing() {
        let now = Instant::now();
        let ago = |ms: u64| now - Duration::from_millis(ms);
        assert!(speed_of(&[(ago(40), 300.0), (ago(20), 200.0), (ago(2), 100.0)]) < -4000.0);
        assert_eq!(speed_of(&[(ago(500), 300.0), (ago(400), 200.0)]), 0.0);
        assert_eq!(speed_of(&[]), 0.0);
    }
}
