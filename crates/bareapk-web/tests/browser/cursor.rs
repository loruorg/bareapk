//! The cursor in a field of a page.

use std::time::{Duration, Instant};

use crate::book::open;

/// A tool that waits until the app rests would wait for ever on a slow computer, and a phone is at rest then.
#[test]
fn a_cursor_that_blinks_lets_the_app_rest() {
    /// The cursor changes at least four times.
    const LONG: Duration = Duration::from_millis(2600);
    let Some(mut s) = open(|_| {}) else { return };
    s.show(
        "<style>*{margin:0}input{display:block;width:100%;height:300px;font-size:200px}</style><input id=a>",
    );
    s.tap(400.0, 300.0);
    s.until("document.activeElement.id", "\"a\"");
    let drawn = || s.book.draws.load(std::sync::atomic::Ordering::Relaxed);
    let blinks = || {
        let start = drawn();
        std::thread::sleep(LONG);
        drawn() - start
    };
    let end = Instant::now() + Duration::from_secs(60);
    while blinks() < 3 {
        assert!(Instant::now() < end, "the cursor does not blink");
    }
    let still = s.host.hold_cursors();
    // One can be on its way.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(blinks(), 0);
    // What the page changes shows all the same.
    let before = drawn();
    s.evaluate("a.value = 'i'");
    let end = Instant::now() + Duration::from_secs(20);
    while drawn() == before {
        assert!(Instant::now() < end, "the letter does not show");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(still);
    assert!(blinks() > 0, "the cursor stands still for ever");
}
