//! The icon of the app on its window. The app draws it once for each version, and the profile keeps it.

use std::{
    fs::File,
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
    sync::Arc,
};

use bareapk_control::{Engine, Reply, Request, SessionInfo};

const SIZE: u32 = 128;

/// RGBA pixels that are not multiplied with their alpha.
pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

fn path(profile: &Path, app: &SessionInfo) -> PathBuf {
    profile.join(format!("icon-{}.png", app.version_code))
}

fn read(path: &Path) -> Option<Icon> {
    let mut reader = png::Decoder::new(BufReader::new(File::open(path).ok()?)).read_info().ok()?;
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    if (info.color_type, info.bit_depth) != (png::ColorType::Rgba, png::BitDepth::Eight) || width > 1024 {
        return None;
    }
    let mut pixels = vec![0; reader.output_buffer_size()?];
    reader.next_frame(&mut pixels).ok()?;
    Some(Icon { width, height, pixels })
}

fn write(path: &Path, icon: &Icon) -> Result<(), png::EncodingError> {
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(path)?), icon.width, icon.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.write_header()?.write_image_data(&icon.pixels)
}

/// The icon of the profile, or a new one from the app. This can wait for the app.
pub fn find(profile: &Path, app: &SessionInfo, engine: &Arc<dyn Engine>) -> Option<Icon> {
    let path = path(profile, app);
    if let Some(icon) = read(&path) {
        return Some(icon);
    }
    let Ok((Reply::Screenshot { width, height, .. }, pixels)) =
        engine.handle(Request::Icon { size: SIZE, shortcut: None })
    else {
        return None;
    };
    let icon = Icon { width, height, pixels };
    // Without the file the app draws the icon again next time.
    let _ = write(&path, &icon);
    Some(icon)
}

/// Puts the icon where the host shows it for a program.
#[cfg(target_os = "macos")]
pub fn show(_: &winit::window::Window, icon: &Icon) {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, icon.width, icon.height);
    encoder.set_color(png::ColorType::Rgba);
    let written = encoder.write_header().and_then(|mut w| w.write_image_data(&icon.pixels));
    let (Ok(()), Some(main)) = (written, MainThreadMarker::new()) else { return };
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&bytes));
    // SAFETY: any image is allowed here.
    unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(image.as_deref()) };
}

/// Puts the icon where the host shows it for a program.
#[cfg(not(target_os = "macos"))]
pub fn show(window: &winit::window::Window, icon: &Icon) {
    if let Ok(icon) = winit::window::Icon::from_rgba(icon.pixels.clone(), icon.width, icon.height) {
        window.set_window_icon(Some(icon));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_icon_comes_back() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("icon-1.png");
        assert!(read(&path).is_none());
        let icon = Icon { width: 2, height: 1, pixels: vec![1, 2, 3, 4, 5, 6, 7, 8] };
        write(&path, &icon).unwrap();
        assert_eq!(read(&path).unwrap().pixels, icon.pixels);
        std::fs::write(&path, "no picture").unwrap();
        assert!(read(&path).is_none());
    }
}
