//! Pages in the small engine, with the fonts of a platform. Without `BAREAPK_IMAGE` each test says so and ends.

use std::path::PathBuf;
use std::sync::Arc;

use bareapk_gfx::bitmap::{Bitmap, ImageInfo};
use bareapk_gfx::canvas::Surface;
use bareapk_gfx::color::Color;
use bareapk_gfx::text::{BreakRules, SystemFonts};
use bareapk_web::page::{Node, Role, Settings, Size};
use bareapk_web::small::{Drawn, Platform, Source};

fn platform() -> Option<Arc<Platform>> {
    let Some(image) = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from) else {
        eprintln!("skipped: BAREAPK_IMAGE is not set");
        return None;
    };
    let fonts = Arc::new(SystemFonts::open(&image, None).unwrap());
    Some(Arc::new(Platform { fonts, rules: Arc::new(BreakRules::open(&image)) }))
}

/// 400 x 800 pixels of the page, one pixel of the screen for each.
const SIZE: Size = Size { width: 400, height: 800, density: 1.0, screen: None };

struct Shown {
    source: Source,
    drawn: Drawn,
}

impl Shown {
    fn new(html: &str) -> Option<Shown> {
        let platform = platform()?;
        let settings = Settings::default();
        let source = Source::read(html, "file:///android_asset/a/page.html", &settings, &mut |_| Ok(None));
        let drawn = source.draw(&platform, SIZE, &settings, "");
        Some(Shown { source, drawn })
    }

    fn tree(&mut self) -> Vec<Node> {
        self.source.tree(&mut self.drawn).unwrap().children
    }

    /// The place of the node with a text or a name.
    fn place(&mut self, name: &str) -> [i32; 4] {
        fn find(nodes: &[Node], name: &str) -> Option<[i32; 4]> {
            nodes.iter().find_map(|n| {
                if n.text == name || n.name == name { Some(n.bounds) } else { find(&n.children, name) }
            })
        }
        let tree = self.tree();
        find(&tree, name).unwrap_or_else(|| panic!("no {name} in {tree:#?}"))
    }

    fn pixels(&self) -> Bitmap {
        let bitmap = Bitmap::new(ImageInfo::rgba(SIZE.width, SIZE.height)).unwrap();
        bitmap.erase(Color::from_argb(if self.drawn.background == 0 {
            0xffff_ffff
        } else {
            self.drawn.background
        }));
        let mut surface = Surface::new(&bitmap);
        surface.draw(|painter| self.drawn.list.play(painter));
        surface.flush();
        bitmap
    }

    fn pixel(&self, x: u32, y: u32) -> u32 {
        self.pixels().pixel(x, y).unwrap().to_argb()
    }
}

#[test]
fn blocks_and_margins() {
    let Some(mut s) = Shown::new(
        "<!doctype html><style>div{height:20px} #a{margin:10px 0 30px} #b{margin:20px auto;width:50%}\
         #c{padding:5px;border:2px solid;margin-top:-10px} #out{margin-bottom:40px;height:auto} #in{margin:15px 0 60px}</style>\
         <div id=a></div><div id=b></div><div id=c></div><div id=out><div id=in></div></div><div id=d></div>",
    ) else {
        return;
    };
    assert!(s.drawn.doubts.is_empty(), "{:?}", s.drawn.doubts);
    // The margin of the body and that of its first child are one.
    assert_eq!(s.place("a"), [8, 10, 392, 30]);
    assert_eq!(s.place("b"), [104, 60, 296, 80]);
    assert_eq!(s.place("c"), [8, 90, 392, 124]);
    assert_eq!(s.place("in"), [8, 139, 392, 159]);
    assert_eq!(s.place("out"), [8, 139, 392, 159]);
    assert_eq!(s.place("d"), [8, 219, 392, 239]);
}

#[test]
fn lines_and_links() {
    let Some(mut s) = Shown::new(
        "<!doctype html><body style='margin:0;font:16px/20px sans-serif'><p style='margin:0;width:120px'>\
         one two <a href=b.html#x>three <b>four</b></a> five six seven</p><p id=e style='margin:0;text-align:right'>end",
    ) else {
        return;
    };
    let link = s.tree().into_iter().find(|n| n.role == Role::Link).unwrap();
    assert_eq!((link.text.as_str(), link.url.as_str()), ("three four", "b.html#x"));
    // It begins in the first line and goes on in the second one.
    assert_eq!((link.bounds[1], link.bounds[3]), (0, 40));
    assert_eq!(s.place("e")[1], 60);
    let end = s.place("end");
    assert_eq!(end[2], 400);
    let hit = s.source.hit(&mut s.drawn, 10.0, 30.0);
    assert_eq!(hit.link.as_deref(), Some("file:///android_asset/a/b.html#x"));
    assert_eq!(s.source.hit(&mut s.drawn, 10.0, 10.0).link, None);
}

#[test]
fn tables_share_their_width() {
    let Some(mut s) = Shown::new(
        "<!doctype html><body style='margin:0'><table style='width:400px;border-collapse:collapse' border=0 cellpadding=0>\
         <tr><td id=a width=100>a<td id=b rowspan=2 style='height:60px'>b<td id=c width=25%>c\
         <tr><td id=d colspan=1 style='height:20px'>d<td id=e>e</table>",
    ) else {
        return;
    };
    assert_eq!((s.place("a")[0], s.place("a")[2]), (0, 100));
    assert_eq!((s.place("b")[0], s.place("b")[2]), (100, 300));
    assert_eq!((s.place("c")[0], s.place("c")[2]), (300, 400));
    let (b, d) = (s.place("b"), s.place("d"));
    assert_eq!((b[1], b[3], d[3]), (0, 60, 60));
}

#[test]
fn flexible_boxes() {
    let Some(mut s) = Shown::new(
        "<!doctype html><body style='margin:0'><div style='display:flex;gap:10px;align-items:center;padding:5px'>\
         <div id=a style='flex:1;height:40px'></div><div id=b style='flex:2;height:20px'></div>\
         <div id=c style='width:60px;height:60px'></div></div><div id=d style='height:5px'></div>",
    ) else {
        return;
    };
    assert!(s.drawn.doubts.is_empty(), "{:?}", s.drawn.doubts);
    assert_eq!(s.place("c"), [335, 5, 395, 65]);
    assert_eq!(s.place("a"), [5, 15, 108, 55]);
    assert_eq!(s.place("b"), [118, 25, 325, 45]);
    assert_eq!(s.place("d"), [0, 70, 400, 75]);
}

#[test]
fn colours_reach_the_screen() {
    let Some(s) = Shown::new(
        "<!doctype html><body style='margin:0;background:#abcdef'><div style='height:50px;background:red;\
         border-bottom:10px solid blue'></div><div style='opacity:.5;height:20px;background:#000'></div>",
    ) else {
        return;
    };
    assert_eq!(s.pixel(200, 25), 0xffff_0000);
    assert_eq!(s.pixel(200, 55), 0xff00_00ff);
    let half = s.pixel(200, 70);
    assert!((half & 0xff).abs_diff(0x78) < 2, "{half:x}");
    assert_eq!(s.pixel(200, 400), 0xffab_cdef);
}

#[test]
fn what_it_cannot_do_is_told() {
    let Some(platform) = platform() else { return };
    let scripts = Settings { runs_scripts: true, ..Settings::default() };
    let doubts = |html: &str, settings: &Settings| {
        let mut load = |_| Err("the page needs the network".to_owned());
        Source::read(html, "about:blank", settings, &mut load).draw(&platform, SIZE, settings, "").doubts
    };
    let plain = Settings::default();
    assert_eq!(doubts("<p>text <b>bold</b>", &plain), Vec::<String>::new());
    assert_eq!(doubts("<script>1</script>", &plain), Vec::<String>::new());
    assert_eq!(doubts("<script>1</script>", &scripts), ["the page has scripts"]);
    assert_eq!(doubts("<p onclick='x()'>1", &scripts), ["the page has scripts"]);
    assert_eq!(doubts("<img src=http://a.b/c.png>", &plain), ["the page needs the network"]);
    assert_eq!(doubts("<div style='float:left'>1</div>", &plain), ["float: left"]);
    assert_eq!(doubts("<video src=x></video>", &plain), ["element: video"]);
    assert_eq!(doubts("<div style='display:grid'>1</div>", &plain), ["display: grid"]);
}

#[test]
fn words_are_found() {
    let Some(platform) = platform() else { return };
    let settings = Settings::default();
    let html = "<p>A needle, a NEEDLE</p><table><tr><td>and one nee<b>dle</b></table>";
    let source = Source::read(html, "about:blank", &settings, &mut |_| Ok(None));
    let mut drawn = source.draw(&platform, SIZE, &settings, "Needle");
    assert_eq!(drawn.found(), 3);
    source.mark(&mut drawn, 2);
    let (first, last) = (source.place_of_match(&mut drawn, 0), source.place_of_match(&mut drawn, 2));
    assert!(first < last, "{first:?} {last:?}");
}

#[test]
fn a_long_page_is_fast_and_wild_ones_do_no_harm() {
    let Some(platform) = platform() else { return };
    let settings = Settings::default();
    let line = "<p>The licence says that <i>nobody</i> gives a warranty, and that a copy of this text goes with the program.</p>";
    let html = line.repeat(2000);
    let start = std::time::Instant::now();
    let source = Source::read(&html, "about:blank", &settings, &mut |_| Ok(None));
    let drawn = source.draw(&platform, SIZE, &settings, "");
    eprintln!("{} KB in {:?}, {} high", html.len() / 1024, start.elapsed(), drawn.height);
    assert!(drawn.height > 100_000.0);
    for wild in [
        "",
        "<",
        "<table><tr><td rowspan=99999 colspan=99999>x",
        "<div style='width:-5px;height:1e30px;margin:-1e30px;font-size:1e9px'>x",
        "<ol start=99999999999><li value=-1>x<li>y",
        "<p style='font-size:0'>x<img width=0 height=0 src=x>",
        "<table><caption>only",
        "<div style='display:flex'><div style='display:flex;flex-direction:column'><p>a<p>b",
        "\u{202e}abc \u{5d0}\u{5d1} <b dir=rtl>\u{627}\u{644}</b>",
    ] {
        Source::read(wild, "about:blank", &settings, &mut |_| Ok(None)).draw(&platform, SIZE, &settings, "x");
    }
    // Deep trees are only found in attacks.
    let deep = "<div>".repeat(3000) + "x";
    let run = std::thread::Builder::new().stack_size(8 << 20).spawn(move || {
        let source = Source::read(&deep, "about:blank", &Settings::default(), &mut |_| Ok(None));
        source.draw(&platform, SIZE, &Settings::default(), "").height
    });
    assert!(run.unwrap().join().is_ok());
}
