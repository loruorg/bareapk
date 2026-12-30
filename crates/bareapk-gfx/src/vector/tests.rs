use super::*;
use crate::animation::{Curve, Endings};
use crate::canvas::Recorder;
use crate::path::PathData;

/// A red square of 5 x 5 at the top left of a picture of 10 x 10.
fn square() -> (Arc<Vector>, Arc<Group>, Arc<VectorPath>) {
    let (group, path) = (Arc::new(Group::default()), Arc::new(VectorPath::default()));
    let data = PathData::parse("M0,0h5v5h-5z").unwrap();
    Part::Path(path.clone()).set_data(Arc::new(data));
    path.update(|p| p.fill_color = 0xffff_0000);
    group.add(Part::Path(path.clone()));
    let root = Arc::new(Group::default());
    root.add(Part::Group(group.clone()));
    let vector = Vector::new(root);
    vector.set_viewport(10.0, 10.0);
    (vector, group, path)
}

fn shown(d: &VectorDraw) -> impl Fn(u32, u32) -> u32 {
    let b = Bitmap::new(ImageInfo::rgba(40, 40)).unwrap();
    Surface::new(&b).draw(|c| d.draw(c));
    move |x, y| b.pixel(x, y).unwrap().to_argb()
}

const ALL: Rect = Rect::new(0.0, 0.0, 40.0, 40.0);

#[test]
fn the_app_and_the_screen_see_their_own_side() {
    let (vector, group, _) = square();
    assert_eq!(vector.place(&Matrix::IDENTITY, &ALL, None), Some(1600));
    let call = VectorDraw::new(vector.clone());
    assert!(call.advance(0, true) && !call.advance(0, true));
    assert_eq!((shown(&call)(19, 19), shown(&call)(21, 21)), (0xffff_0000, 0));
    group.update(|p| p.translation = (5.0, 5.0));
    // Only a frame that takes the changes over shows them.
    assert!(!call.advance(0, false));
    assert_eq!(shown(&call)(19, 19), 0xffff_0000);
    let b = Bitmap::new(ImageInfo::rgba(40, 40)).unwrap();
    Surface::new(&b).draw(|c| vector.draw_staged(c));
    assert_eq!(b.pixel(21, 21).unwrap().to_argb(), 0xffff_0000);
    assert!(call.advance(0, true));
    assert_eq!((shown(&call)(19, 19), shown(&call)(21, 21)), (0, 0xffff_0000));
}

#[test]
fn a_picture_keeps_the_look() {
    let (vector, group, _) = square();
    vector.place(&Matrix::scale(0.5, 0.5), &ALL, None);
    let mut recorder = Recorder::for_picture(40, 40);
    recorder.push(Op::Concat(Matrix::scale(0.5, 0.5)));
    recorder.push(Op::Live(Arc::new(VectorDraw::new(vector.clone()))));
    let list = recorder.finish();
    group.update(|p| p.translation = (5.0, 5.0));
    let b = Bitmap::new(ImageInfo::rgba(40, 40)).unwrap();
    Surface::new(&b).draw(|c| list.play(c));
    let at = |x, y| b.pixel(x, y).unwrap().to_argb();
    assert_eq!((at(0, 0), at(9, 9), at(11, 11)), (0xffff_0000, 0xffff_0000, 0));
}

#[test]
fn trims_and_turns() {
    let (vector, group, path) = square();
    path.update(|p| {
        p.fill_color = 0;
        (p.stroke_color, p.stroke_width) = (0xff00_ff00, 1.0);
        p.trim = [0.0, 0.25, 0.0];
    });
    vector.place(&Matrix::IDENTITY, &ALL, None);
    let call = VectorDraw::new(vector.clone());
    call.advance(0, true);
    // The first side is left.
    let at = shown(&call);
    assert_eq!((at(10, 0), at(19, 10), at(10, 19)), (0xff00_ff00, 0, 0));
    group.update(|p| (p.rotation, p.pivot) = (90.0, (5.0, 5.0)));
    call.advance(0, true);
    let at = shown(&call);
    assert_eq!((at(10, 0), at(39, 10)), (0, 0xff00_ff00));
}

#[test]
fn tracks_run_and_repeat() {
    let (vector, group, path) = square();
    vector.place(&Matrix::IDENTITY, &ALL, None);
    let call = VectorDraw::new(vector.clone());
    call.advance(0, true);
    let a = VectorAnimator::default();
    let track = |change, repeats| Track {
        change,
        curve: Curve::Linear,
        delay: 0,
        duration: 100,
        repeats,
        repeat: Repeat::Reverse,
    };
    a.add(track(Change::Group(group.clone(), 5, vec![0.0, 10.0]), Some(1)));
    a.add(track(Change::Color(path.clone(), 3, vec![0xffff_0000, 0xff00_00ff]), None));
    a.start(Arc::new(|| {}), false);
    let mut out = Endings::default();
    assert!(!a.frame(1000, true, &mut out));
    assert!(!a.frame(1050, false, &mut out));
    assert!(call.advance(0, false));
    let at = shown(&call);
    let middle = at(22, 5);
    assert_eq!(at(18, 5), 0);
    // Half of the light of both colors.
    assert_eq!(middle, 0xffbc_00bc);
    a.frame(1150, false, &mut out);
    assert_eq!(shown(&call)(22, 5), middle);
    a.frame(1250, false, &mut out);
    assert_eq!(shown(&call)(2, 5), middle);
    a.end();
    assert!(a.frame(1260, true, &mut out));
    assert_eq!(out.0.len(), 1);
    // What the animator has left is what the app reads after the next frame.
    call.advance(0, true);
    assert_eq!(path.read(|p| p.fill_color), 0xff00_00ff);
}
