//! Tells for each page whether the small engine can show it, and if not, why.
//!
//! `BAREAPK_IMAGE=... cargo run --release -p bareapk-web --example look -- a.html b.html`

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use bareapk_gfx::text::{BreakRules, SystemFonts};
use bareapk_web::page::{Settings, Size};
use bareapk_web::small::{Part, Platform, Source};

/// A phone in the hand.
const SIZE: Size = Size { width: 1080, height: 2200, density: 2.625, screen: None };

fn main() -> Result<(), String> {
    let image = std::env::var_os("BAREAPK_IMAGE").map(PathBuf::from).ok_or("BAREAPK_IMAGE is not set")?;
    let fonts = SystemFonts::open(&image, None).map_err(|e| format!("the fonts of the platform: {e}"))?;
    let platform = Arc::new(Platform { fonts: Arc::new(fonts), rules: Arc::new(BreakRules::open(&image)) });
    // With scripts on, a page that has some is one for a browser.
    let settings = Settings { runs_scripts: true, ..Settings::default() };
    for path in std::env::args().skip(1) {
        let html = std::fs::read(&path).map_err(|e| format!("{path}: {e}"))?;
        let folder = Path::new(&path).parent().unwrap_or(Path::new("."));
        let start = Instant::now();
        let source =
            Source::read(&String::from_utf8_lossy(&html), "file:///", &settings, &mut |part| match part {
                Part::Sheet(url) | Part::Picture(url) => match url.strip_prefix("file:///") {
                    Some(name) => Ok(std::fs::read(folder.join(name)).ok()),
                    None => Err(format!("it needs {url}")),
                },
            });
        let drawn = source.draw(&platform, SIZE, &settings, "");
        let time = start.elapsed().as_millis();
        let verdict = if drawn.doubts.is_empty() { "small".into() } else { drawn.doubts.join(", ") };
        println!("{path}: {} KB, {time} ms, {:.0} px high: {verdict}", html.len() / 1024, drawn.height);
    }
    Ok(())
}
