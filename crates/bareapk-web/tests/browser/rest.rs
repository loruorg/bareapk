//! Pages with an animation that nobody sees. The browser sends pictures of it all the time, and all of them are the same.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use bareapk_web::page::{Picture, Size};

use crate::book::{open, open_with};

const LIME: u32 = 0xff00_ff00;
const BLUE: u32 = 0xff00_00ff;
const RED: u32 = 0xffff_0000;
const BLACK: u32 = 0xff00_0000;

#[test]
fn a_hidden_animation_hides_no_change() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(
        "<style>*{margin:0}@keyframes turn{to{transform:rotate(1turn)}}\
         i{position:absolute;width:200px;height:200px;background:red;animation:turn 1s linear infinite}\
         b{position:absolute;inset:0;background:lime}</style><i id=i></i><b id=b onclick=\"b.style.background='red'\"></b>",
    );
    s.until_colour(400, 600, LIME);
    // By itself, long after the browser has sent only equal pictures.
    s.evaluate("setTimeout(() => { b.style.background = 'blue' }, 2000)");
    s.until_colour(400, 600, BLUE);
    std::thread::sleep(std::time::Duration::from_secs(2));
    s.tap(400.0, 600.0);
    s.until_colour(400, 600, RED);
    // The last picture of the animation is also the one with the change.
    s.evaluate("setTimeout(() => { i.remove(); b.style.background = 'black' }, 2000)");
    s.until_colour(400, 600, BLACK);
}

/// At this density the screen has no whole number of units of a page, and the browser rounds its pictures in two ways. The
/// device can have had another density when the browser started.
#[test]
fn a_still_page_rests_on_each_screen() {
    for start in [2.625, 2.0] {
        let Some(mut s) = open_with(|o| o.density = start, |s| s.wide_viewport = false) else { return };
        s.page.set_size(Size { width: 1080, height: 2160, density: 2.625, screen: None });
        s.show("<body style='margin:0;background:lime'><h1>Still</h1>");
        let has_come = || match s.page.picture() {
            Picture::Pixels { bitmap, .. } => bitmap.width() >= 1080 && bitmap.height() >= 2160,
            _ => false,
        };
        while !has_come() {
            std::thread::sleep(Duration::from_millis(20));
        }
        // The newest of them say why a page has no rest.
        let steps = RefCell::new(VecDeque::new());
        let is_busy = |_: &u32| {
            std::thread::sleep(Duration::from_millis(10));
            let step = s.host.describe_pictures();
            let mut steps = steps.borrow_mut();
            if steps.back().is_none_or(|(_, last)| *last != step) {
                steps.push_back((Instant::now(), step));
                let more = steps.len().saturating_sub(30);
                steps.drain(..more);
            }
            s.host.is_drawing()
        };
        // The last look at the picture comes now. It takes a moment, also when the browser has lost a question before it.
        let busy = (0..500).filter(is_busy).count();
        assert!(busy < 300, "{start}: a picture was on its way {busy} times of the first 500: {steps:#?}");
        // On a slow computer that look ends later.
        let is_still = (0..25).any(|_| (0..100).filter(is_busy).count() == 0);
        assert!(is_still, "{start}: no second without a picture on its way: {steps:#?}");
        let busy = (0..300).filter(is_busy).count();
        assert!(busy < 10, "{start}: a picture was on its way {busy} times of 300: {steps:#?}");
    }
}
