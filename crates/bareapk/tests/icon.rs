//! The icon that `bareapk info` draws from the resources is the one that the running app draws. It needs the platform and the
//! small apps of `cargo xtask app-fixtures`.

// This test needs another density than the others.
#[allow(dead_code)]
mod common;

use std::io::Cursor;

use bareapk::AppPackage;

fn pixels(png: &[u8]) -> Vec<u8> {
    let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    reader.next_frame(&mut pixels).unwrap();
    pixels
}

#[test]
fn both_ways_give_the_same_icon() {
    const SIZE: u32 = 189;
    // At 420 dpi an adaptive icon has 189 pixels, so that lengths in dp are the same in both.
    let Some(apk) = common::apk("shortcuts") else { return };
    let Some(common::Session { app, _folder }) = common::begin_with(&apk, 420) else { return };
    // A program asks for it directly after the start.
    let from_app = pixels(&app.icon(SIZE, None).unwrap());
    let package = AppPackage::inspect(&[apk], Some(SIZE)).unwrap();
    assert_eq!((package.signers.len(), package.lineage.len(), package.signature_error), (1, 0, None));
    let from_file = pixels(&package.icon.expect("the resources are enough"));
    assert_eq!(from_app.len(), from_file.len());
    let far = from_app.iter().zip(&from_file).filter(|(a, b)| a.abs_diff(**b) > 24).count();
    // Edges can differ, because the app draws on whole pixels.
    assert!(far < from_app.len() / 50, "{far} of {} values differ", from_app.len());
    assert!(app.icon(0, None).is_err());
}
