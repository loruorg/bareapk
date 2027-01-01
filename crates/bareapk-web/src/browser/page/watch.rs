//! While a page rests, the browser sends small pictures of it. Nobody unpacks them: they only tell whether the page has changed,
//! and then the whole ones come again.

use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use serde_json::{Value, json};

use super::{Core, Place};
use crate::browser::flow;
use crate::browser::frames::Packed;
use crate::browser::rest::Release;

/// A small picture has this part of the width and the height.
const PART: u32 = 3;
/// A change can be too small for a small picture, so the page is looked at in this time.
const LOOK: Duration = Duration::from_secs(5);
/// A picture of a stream that has ended is on its way for no longer.
const LATEST: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Watch {
    is_on: bool,
    /// The last small picture, as the browser has packed it.
    last: Option<String>,
    /// When the page was looked at, or when the small pictures have ended.
    since: Option<Instant>,
}

impl Core {
    /// Lets small pictures come when the page begins to rest, and whole ones afterwards.
    pub(super) fn follow_rest(&self, place: &Place) {
        {
            let mut state = self.state.lock();
            let is_on = state.rest.is_on();
            if state.watch.is_on == is_on {
                return;
            }
            state.watch = Watch { is_on, last: None, since: Some(Instant::now()) };
            if is_on {
                state.rest.begins();
            }
        }
        self.cast(place);
    }

    /// The form of the pictures that the browser sends by itself.
    pub(super) fn form(&self) -> Value {
        let state = self.state.lock();
        if state.watch.is_on {
            let (width, height) = (state.size.width.div_ceil(PART), state.size.height.div_ceil(PART));
            return json!({ "format": "png", "maxWidth": width, "maxHeight": height, "everyNthFrame": 1 });
        }
        let format = if state.flow.is_fast() { "jpeg" } else { "png" };
        json!({ "format": format, "quality": 85, "everyNthFrame": 1 })
    }

    /// Takes a small picture. False for a whole one.
    pub(in crate::browser) fn watches(&self, picture: &Packed) -> bool {
        let Some(stream) = picture.number else { return false };
        let now = Instant::now();
        let (place, release, looks) = {
            let mut state = self.state.lock();
            let is_recent = state.watch.since.is_some_and(|since| now < since + LATEST);
            if !(state.watch.is_on || is_recent) || !is_small(&picture.file, state.size.width) {
                return false;
            }
            let Some(place) = state.place.clone() else { return true };
            if state.streams.is_old(stream, now) || !state.watch.is_on {
                (place, Release { stream, answers: 1, looks: false }, false)
            } else {
                // For a look at the page, the browser draws it in another size for a moment.
                let is_echo = flow::is_echo(picture.taken, state.asked.newest, state.answered);
                let is_first = state.watch.last.is_none() && !is_echo;
                let is_same = is_echo || is_first || state.watch.last.as_ref() == Some(&picture.file);
                if !is_echo {
                    state.watch.last = Some(picture.file.clone());
                }
                // What has changed before the first one is in none of them.
                let looks = is_first || state.watch.since.is_none_or(|since| now >= since + LOOK);
                if looks {
                    state.watch.since = Some(now);
                }
                state.flow.beats(picture.taken, now);
                (place, state.rest.came(stream, is_same, now), looks)
            }
        };
        self.release(&place, &release);
        if looks {
            self.want_picture();
        }
        true
    }
}

/// Whether a PNG file in Base64 has at most half of this width.
fn is_small(file: &str, width: u32) -> bool {
    // The width is in the bytes 16 to 19.
    let head = file.get(..32).and_then(|head| BASE64_STANDARD.decode(head).ok());
    let own =
        head.filter(|head| head.starts_with(b"\x89PNG")).and_then(|head| head.get(16..20)?.try_into().ok());
    own.is_some_and(|own| u32::from_be_bytes(own) * 2 <= width)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_small_pictures() {
        let mut file = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\x01\x68\0\0\x02\xd0\x08\x06\0\0\0".to_vec();
        file.extend([0; 9]);
        let text = BASE64_STANDARD.encode(&file);
        assert!(is_small(&text, 720) && !is_small(&text, 719) && !is_small("", 720));
        file[1] = b'J';
        assert!(!is_small(&BASE64_STANDARD.encode(&file), 720));
    }
}
