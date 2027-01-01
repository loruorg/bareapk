//! Pages with an animation that nobody sees. The browser sends pictures of it all the time, and all of them are the same.

use crate::book::open;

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
