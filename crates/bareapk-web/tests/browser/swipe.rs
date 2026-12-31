//! A finger that moves over a page.

use std::time::Duration;

use bareapk_web::page::*;

use crate::book::{Session, open};

fn swipe(s: &Session, from: f32, to: f32) {
    const STEPS: u8 = 20;
    let finger = |x: f32| vec![Finger { id: 0, x, y: 600.0, pressure: 1.0 }];
    s.page.input(Input::Touch { action: TouchAction::Down, fingers: finger(from) });
    for step in 1..=STEPS {
        std::thread::sleep(Duration::from_millis(15));
        let x = from + (to - from) * f32::from(step) / f32::from(STEPS);
        s.page.input(Input::Touch { action: TouchAction::Move, fingers: finger(x) });
    }
    s.page.input(Input::Touch { action: TouchAction::Up, fingers: vec![] });
}

#[test]
fn a_swipe_to_the_side_stays_on_the_page() {
    let Some(mut s) = open(|_| {}) else { return };
    s.book.file(
        "https://own.test/dir/two.html",
        "text/html",
        "<title>Two</title><p>two<script>ends = 0; addEventListener('touchend', () => ends++)</script>",
    );
    s.show("<a id=a href=two.html>a</a>");
    s.evaluate("document.getElementById('a').click()");
    s.wait("finished https://own.test/dir/two.html");
    s.until_drawn();
    for (count, (from, to)) in [(150.0, 650.0), (650.0, 150.0)].into_iter().enumerate() {
        swipe(&s, from, to);
        s.until("ends", &(count + 1).to_string());
        // A browser that goes back does so after the finger has left the page.
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(s.evaluate("[location.pathname, ends]"), format!("[\"/dir/two.html\",{}]", count + 1));
    }
}
