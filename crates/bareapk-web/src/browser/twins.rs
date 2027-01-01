//! Two pictures of a page that may be the same. One that the browser sends by itself and one that it gives when asked can differ in
//! their size by a few rows or columns: a page has whole units, and at the density of some screens they end inside of a pixel.

use bareapk_gfx::bitmap::Bitmap;

/// The bytes of a row and the rows that both have. None for pictures of two kinds, and when one is larger by more than the edge.
fn common(a: &Bitmap, b: &Bitmap, edge: u32) -> Option<(usize, usize)> {
    let is_near = a.width().abs_diff(b.width()) <= edge && a.height().abs_diff(b.height()) <= edge;
    let (width, height) = (a.width().min(b.width()), a.height().min(b.height()));
    if !is_near || width == 0 || a.info().format != b.info().format {
        return None;
    }
    let pixel = a.info().stride() / a.width() as usize;
    Some((width as usize * pixel, height as usize))
}

/// The rows that two pictures have in common, side by side.
pub(super) fn each_row(
    a: &Bitmap,
    b: &Bitmap,
    edge: u32,
    mut look: impl FnMut(&[u8], &[u8]) -> bool,
) -> Option<bool> {
    let (row, rows) = common(a, b, edge)?;
    let (x, y) = (a.read(), b.read());
    Some((0..rows).all(|n| look(&x.bytes()[n * a.stride()..][..row], &y.bytes()[n * b.stride()..][..row])))
}

/// Whether both show the same. Only the pixels count, because the browser packs its pictures in two ways.
pub(super) fn are_same(a: &Bitmap, b: &Bitmap, edge: u32) -> bool {
    each_row(a, b, edge, |a, b| a == b) == Some(true)
}

#[cfg(test)]
mod tests {
    use bareapk_gfx::bitmap::ImageInfo;

    use super::*;

    fn gray(width: u32, height: u32, last: u8) -> Bitmap {
        let bitmap = Bitmap::new(ImageInfo::rgba(width, height)).unwrap();
        {
            let mut pixels = bitmap.write();
            pixels.bytes_mut().fill(0x80);
            let row = bitmap.stride();
            pixels.bytes_mut()[row * 20..row * 20 + 4].fill(last);
        }
        bitmap
    }

    #[test]
    fn an_edge_is_no_difference() {
        let page = gray(40, 60, 0);
        for (width, height) in [(40, 60), (40, 61), (41, 60), (39, 59)] {
            assert!(are_same(&page, &gray(width, height, 0), 1), "{width} x {height}");
            assert!(!are_same(&gray(width, height, 1), &page, 1), "{width} x {height}");
        }
        for (width, height) in [(40, 62), (42, 60), (60, 40)] {
            assert!(!are_same(&page, &gray(width, height, 0), 1), "{width} x {height}");
        }
        assert!(are_same(&page, &gray(42, 58, 0), 2));
    }
}
