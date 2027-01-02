//! The pictures of a page: they come, in the right size, and the last one shows the last state.

use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

use bareapk_web::page::*;

use crate::book::{PATIENCE, open};

/// Without a switch, a browser on Linux draws WebGL with the processor, also beside a fast card.
#[cfg(target_os = "linux")]
#[test]
fn webgl_uses_the_card_of_the_computer() {
    let devices = std::fs::read_dir("/dev/dri").into_iter().flatten().flatten().map(|entry| entry.path());
    let mut cards = devices.filter(|path| path.to_string_lossy().contains("renderD"));
    if !cards.any(|card| std::fs::File::options().read(true).write(true).open(card).is_ok()) {
        eprintln!("skipped: this computer has no graphics card");
        return;
    }
    for is_without_card in [false, true] {
        let wish = |o: &mut bareapk_web::browser::Options| o.is_without_card = is_without_card;
        let Some(mut s) = crate::book::open_with(wish, |_| {}) else { return };
        s.show("<canvas>");
        let name = s.evaluate(
            "(gl => gl.getParameter(gl.getExtension('WEBGL_debug_renderer_info').UNMASKED_RENDERER_WEBGL))\
             (document.querySelector('canvas').getContext('webgl'))",
        );
        assert_eq!(name.contains("SwiftShader"), is_without_card, "{name}");
    }
}

/// The browser sets back the size of a page after each picture that is asked for. A size that comes meanwhile must stay.
#[test]
fn a_new_size_stays() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<!doctype html><meta name=viewport content='width=device-width'><p>words</p>");
    for n in 0..60 {
        let width = if n % 2 == 0 { 600 } else { 800 };
        // Each of these lets a question for a picture go out at another moment before the next size.
        s.page.set_size(Size { width: 700, height: 1200, density: 2.0, screen: None });
        std::thread::sleep(Duration::from_millis(70 + n));
        s.page.set_size(Size { width, height: 1200, density: 2.0, screen: None });
        std::thread::sleep(Duration::from_millis(250));
        s.until("innerWidth", &(width / 2).to_string());
    }
}

/// Every phone has WebGL, so pages rely on it.
#[test]
fn pages_have_webgl() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(
        "<canvas id=c></canvas><script>const g = c.getContext('webgl2'); const p = new Uint8Array(4);\
         if (g) { g.clearColor(1, 0, 0, 1); g.clear(g.COLOR_BUFFER_BIT); g.readPixels(0, 0, 1, 1, g.RGBA, g.UNSIGNED_BYTE, p) }\
         </script>",
    );
    assert_eq!(s.evaluate("[!!g, ...p]"), "[true,255,0,0,255]");
}

/// A device can change its density while an app runs.
#[test]
fn a_page_follows_the_density() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(
        "<meta name=viewport content='width=device-width'><style>*{margin:0}</style><body style='background:rgb(10,200,30)'>\
         <div style='width:100px;height:100px;background:rgb(200,0,0)'></div><script>at = '';\
         ontouchstart = e => at = Math.round(e.touches[0].clientX) + ',' + Math.round(e.touches[0].clientY)</script>",
    );
    for (width, height, density) in [(720, 1280, 3.0), (800, 1200, 2.0), (720, 1280, 1.5)] {
        s.page.set_size(Size { width, height, density, screen: None });
        let edge = (100.0 * density) as u32;
        let end = Instant::now() + PATIENCE;
        loop {
            if let Picture::Pixels { bitmap, .. } = s.page.picture() {
                let is = |x: u32, wanted: u32| bitmap.pixel(x, 9).is_some_and(|c| c.to_argb() == wanted);
                let fits = bitmap.width().abs_diff(width) <= 2 && bitmap.height().abs_diff(height) <= 2;
                if fits && is(edge - 5, 0xffc8_0000) && is(edge + 5, 0xff0a_c81e) {
                    break;
                }
            }
            if Instant::now() > end {
                let Picture::Pixels { bitmap, .. } = s.page.picture() else { panic!("there is no picture") };
                let red =
                    (0..bitmap.width()).take_while(|x| bitmap.pixel(*x, 9).unwrap().to_argb() == 0xffc8_0000);
                let (red, size) = (red.count(), (bitmap.width(), bitmap.height()));
                panic!("at density {density} the picture is {size:?} with {red} red pixels");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        s.until(&format!("Math.abs(devicePixelRatio - {density}) < 0.01"), "true");
        s.tap(100.0 * density, 200.0 * density);
        s.until("at", "\"100,200\"");
        s.evaluate("at = ''");
    }
}

/// An app can load a page before its view has a size.
#[test]
fn a_page_with_a_late_size_has_pictures() {
    let Some(mut s) = open(|_| {}) else { return };
    s.page = s.host.open(s.book.clone());
    s.page.set_settings(Settings { runs_scripts: true, wide_viewport: true, ..Settings::default() });
    s.show("<body style='background:rgb(10,200,30)'>");
    s.page.set_size(Size { width: 800, height: 1200, density: 2.0, screen: None });
    let end = Instant::now() + PATIENCE;
    let has_colour = |picture: Picture| match picture {
        Picture::Pixels { bitmap, .. } => {
            bitmap.pixel(400, 600).is_some_and(|colour| colour.to_argb() == 0xff0a_c81e)
        }
        _ => false,
    };
    while !has_colour(s.page.picture()) {
        assert!(Instant::now() < end, "no picture came");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn has_text(parts: &[Node], text: &str) -> bool {
    parts.iter().any(|part| part.text == text || has_text(&part.children, text))
}

/// The parts of a page come faster than its picture. A controller that has read them must not get an older picture.
#[test]
fn a_picture_is_as_new_as_the_parts() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<body style='margin:0'><p id=p>none</p>");
    for (n, colour) in [0xffff_0000_u32, 0xff00_ff00, 0xff00_00ff].into_iter().cycle().take(30).enumerate() {
        let css = colour & 0xff_ffff;
        s.evaluate(&format!("p.textContent = 'n{n}'; document.body.style.background = '#{css:06x}'; 0"));
        let (tell, told) = sync_channel(1);
        s.page.tree(Box::new(move |t| drop(tell.send(t))));
        let (parts, wanted) = (told.recv_timeout(PATIENCE).unwrap(), format!("n{n}"));
        assert!(has_text(&parts, &wanted), "{wanted} is not in {parts:?}");
        s.host.wait_for_pictures(PATIENCE);
        assert!(!s.host.wait_for_pictures(PATIENCE), "{n}: once is enough");
        let Picture::Pixels { bitmap, .. } = s.page.picture() else { panic!("{n}: no picture") };
        let seen = bitmap.pixel(700, 1100).unwrap().to_argb();
        // Pictures of a page that moves are packed with a loss.
        let apart = (0..4).map(|i| (seen >> (i * 8) & 0xff).abs_diff(colour >> (i * 8) & 0xff)).max();
        assert!(apart < Some(24), "{n}: {seen:x} and not {colour:x}");
    }
}

#[test]
fn pictures_come() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show("<style>*{margin:0}</style><body style='background:rgb(10,200,30)'><p style='height:2000px'>");
    s.until_colour(400, 600, 0xff0a_c81e);
}

/// Apps let the words of a page come first, and allow its pictures when it has finished.
#[test]
fn pictures_come_when_they_may() {
    let Some(mut s) = open(|s| s.loads_images = false) else { return };
    let picture = "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'/>";
    s.book.file("https://own.test/dir/one.svg", "image/svg+xml", picture);
    s.book.file("https://own.test/dir/two.svg", "image/svg+xml", picture);
    s.show(
        "<style>div { height: 9px; background: url(two.svg) }</style><img id=i src=one.svg><div id=d></div>",
    );
    assert_eq!(s.evaluate("[i.naturalWidth, d.style.backgroundImage]"), "[0,\"\"]");
    s.page.set_settings(Settings { runs_scripts: true, wide_viewport: true, ..Settings::default() });
    s.until("i.naturalWidth", "9");
    s.until("d.style.backgroundImage.includes('two.svg')", "true");
    let lines = s.book.lines.lock().unwrap().clone();
    assert!(!lines.iter().any(|l| l.starts_with("error")), "{lines:#?}");
}

/// The size of a view often comes while the browser changes to the page.
#[test]
fn a_page_moves_on_after_a_size_during_its_load() {
    let Some(mut s) = open(|_| {}) else { return };
    let size = Size { width: 800, height: 1200, density: 2.0, screen: None };
    for round in 0..8u32 {
        s.page = s.host.open(s.book.clone());
        s.page.set_settings(Settings { runs_scripts: true, wide_viewport: true, ..Settings::default() });
        s.page.set_size(size);
        let page = s.page.clone();
        let sizes = std::thread::spawn(move || {
            for i in 0..round * 3 {
                page.set_size(Size { height: 1200 + i % 2, ..size });
                std::thread::sleep(Duration::from_millis(5));
            }
            page.set_size(size);
        });
        s.show("<style>*{margin:0}</style><body style='background:white'>");
        sizes.join().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        s.evaluate(&format!("document.body.style.background = 'rgb({round},64,128)'"));
        let wanted = 0xff00_4080 | round << 16;
        let end = Instant::now() + PATIENCE;
        let has_colour = |picture: Picture| match picture {
            Picture::Pixels { bitmap, .. } => {
                bitmap.pixel(400, 600).is_some_and(|colour| colour.to_argb() == wanted)
            }
            _ => false,
        };
        while !has_colour(s.page.picture()) {
            assert!(Instant::now() < end, "no new picture came in round {round}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// The noise makes each picture slow to pack and to unpack, so several are on their way at the same time.
#[test]
fn the_last_picture_shows_the_last_state() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(
        "<style>*{margin:0}canvas{width:100%;height:500px;display:block}p{height:300px}</style>\
         <canvas width=400 height=500></canvas><p>",
    );
    s.evaluate(
        "(() => { const c = document.querySelector('canvas').getContext('2d'); const d = c.createImageData(400, 500);\
         for (let i = 0; i < d.data.length; i++) d.data[i] = i % 4 == 3 ? 255 : Math.random() * 256;\
         c.putImageData(d, 0, 0) })()",
    );
    for round in 0..30u32 {
        let steps = round % 6;
        // An unsharp picture changes a color a little. It must not look like that of another round.
        let red = round * 8;
        s.evaluate(&format!(
            "(() => {{ let left = {steps}; const p = document.querySelector('p');\
             const step = () => {{ p.style.background = left ? `rgb(${{left}},0,0)` : 'rgb({red},64,128)';\
             if (left--) requestAnimationFrame(step) }}; step() }})()"
        ));
        let end = Instant::now() + PATIENCE;
        let mut seen = None;
        while seen != Some(0xff00_4080 | red << 16) {
            assert!(Instant::now() < end, "after {steps} steps in round {round} the colour is {seen:x?}");
            std::thread::sleep(Duration::from_millis(10));
            if let Picture::Pixels { bitmap, .. } = s.page.picture() {
                seen = bitmap.pixel(400, 1100).map(|colour| colour.to_argb());
            }
        }
    }
}

/// After each question for a picture the browser sends others by itself. A change of the page while they are on their way has no
/// picture of its own.
#[test]
fn a_change_behind_other_pictures_shows() {
    let Some(mut s) = open(|_| {}) else { return };
    s.show(
        "<style>*{margin:0}canvas{width:100%;height:500px;display:block}p{height:300px}</style>\
         <canvas width=400 height=500></canvas><p>",
    );
    s.evaluate(
        "(() => { const c = document.querySelector('canvas').getContext('2d'); const d = c.createImageData(400, 500);\
         for (let i = 0; i < d.data.length; i++) d.data[i] = i % 4 == 3 ? 255 : Math.random() * 256;\
         c.putImageData(d, 0, 0) })()",
    );
    for round in 1..32_u32 {
        let red = round * 8;
        // First many pictures, then single changes at other times after the last one.
        let steps = if round % 4 == 1 { 6 } else { 0 };
        std::thread::sleep(Duration::from_millis(u64::from(round * 37 % 260)));
        s.evaluate(&format!(
            "(() => {{ let left = {steps}; const p = document.querySelector('p');\
             const step = () => {{ p.style.background = left ? `rgb(${{left}},0,0)` : 'rgb({red},64,128)';\
             if (left--) requestAnimationFrame(step) }}; step() }})()"
        ));
        let start = Instant::now();
        let mut seen = None;
        while seen != Some(0xff00_4080 | red << 16) {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "round {round} shows {seen:x?} after {:?}",
                start.elapsed()
            );
            std::thread::sleep(Duration::from_millis(5));
            if let Picture::Pixels { bitmap, .. } = s.page.picture() {
                seen = bitmap.pixel(400, 1100).map(|colour| colour.to_argb());
            }
        }
    }
}
