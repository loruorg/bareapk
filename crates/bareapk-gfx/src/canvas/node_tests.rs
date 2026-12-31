//! Trees of nodes: what they draw and what a change damages.

use std::sync::Arc;

use super::*;
use crate::bitmap::{Bitmap, ImageInfo};
use crate::color::Color;
use crate::filter::ImageFilter;
use crate::geom::{IRect, Matrix, Rect, pt};
use crate::path::Path;
use crate::raster::BlendMode;
use crate::shader::TileMode;

const RED: Color = Color::new(1.0, 0.0, 0.0, 1.0);
const GREEN: Color = Color::new(0.0, 1.0, 0.0, 1.0);
const BLUE: Color = Color::new(0.0, 0.0, 1.0, 1.0);

fn fill(c: Color) -> Arc<Paint> {
    Arc::new(Paint::fill(c))
}

/// A node at a place whose content is made by `f`.
fn node(r: [i32; 4], f: impl FnOnce(&mut Recorder)) -> Arc<Node> {
    let n = Node::new("test");
    n.update(|p| [p.left, p.top, p.right, p.bottom] = r);
    let mut rec = Recorder::new(r[2] - r[0], r[3] - r[1]);
    f(&mut rec);
    n.set_list(Some(rec.finish()));
    n
}

fn block(r: [i32; 4], c: Color) -> Arc<Node> {
    node(r, |rec| rec.push(Op::Rect(Rect::new(0.0, 0.0, 1000.0, 1000.0), fill(c))))
}

fn frame(root: &Arc<Node>) -> (Bitmap, IRect) {
    let b = Bitmap::new(ImageInfo::rgba(100, 100)).unwrap();
    b.erase(Color::WHITE);
    let damage = root.sync(0).pixels(IRect::new(0, 0, 100, 100));
    Surface::new(&b).draw(|c| root.draw(c));
    (b, damage)
}

fn at(b: &Bitmap, x: u32, y: u32) -> u32 {
    b.pixel(x, y).unwrap().to_argb()
}

#[test]
fn without_overlaps_each_call_gets_the_alpha() {
    let child = node([0, 0, 50, 50], |rec| {
        rec.push(Op::Color(RED, BlendMode::SrcOver));
        rec.push(Op::Color(BLUE, BlendMode::SrcOver));
    });
    let root = node([0, 0, 100, 100], |rec| rec.push(Op::Node(child.clone())));
    for (overlapping, expected) in [(false, 0xff80_40bf_u32), (true, 0xff80_80ff)] {
        child.update(|p| (p.alpha, p.overlapping) = (0.5, overlapping));
        let (b, _) = frame(&root);
        let got = at(&b, 20, 20);
        let near = got.to_be_bytes().iter().zip(expected.to_be_bytes()).all(|(a, b)| a.abs_diff(b) <= 1);
        assert!(near, "{overlapping}: {got:x} {expected:x}");
    }
}

#[test]
fn properties_place_and_cut_the_content() {
    let child = block([10, 20, 40, 60], RED);
    let root = node([0, 0, 100, 100], |rec| {
        rec.translate(5.0, 0.0);
        rec.push(Op::Node(child.clone()));
    });
    let (b, damage) = frame(&root);
    // Nothing else of the root can paint.
    assert_eq!(damage, IRect::new(15, 20, 45, 60));
    assert_eq!(
        (at(&b, 15, 20), at(&b, 14, 20), at(&b, 44, 59), at(&b, 45, 59)),
        (0xffff0000, 0xffffffff, 0xffff0000, 0xffffffff)
    );
    assert!(root.sync(0).damage.is_empty());
    child.update(|p| {
        p.translation[0] = 10.0;
        (p.alpha, p.overlapping) = (0.5, true);
    });
    let (b, damage) = frame(&root);
    assert_eq!(damage, IRect::new(15, 20, 55, 60));
    assert_eq!((at(&b, 20, 30), at(&b, 30, 30)), (0xffffffff, 0xffff7f7f));
    child.update(|p| {
        p.alpha = 1.0;
        p.translation[0] = 0.0;
        p.scale = [0.5, 0.5];
    });
    let (b, _) = frame(&root);
    assert_eq!((at(&b, 21, 30), at(&b, 23, 31), at(&b, 23, 29)), (0xffffffff, 0xffff0000, 0xffffffff));
    child.update(|p| {
        p.scale = [1.0; 2];
        p.clip_to_outline = true;
        p.outline = Outline::Round { rect: Rect::new(0.0, 0.0, 30.0, 40.0), radius: 15.0, alpha: 1.0 };
    });
    let (b, _) = frame(&root);
    assert_eq!((at(&b, 16, 21), at(&b, 30, 40)), (0xffffffff, 0xffff0000));
    child.update(|p| p.reveal = Some((15.0, 20.0, 5.0)));
    let (b, _) = frame(&root);
    assert_eq!((at(&b, 30, 40), at(&b, 30, 50)), (0xffff0000, 0xffffffff));
}

#[test]
fn equal_content_is_a_change_without_damage() {
    let content = || {
        let mut rec = Recorder::new(50, 50);
        rec.push(Op::Rect(Rect::new(0.0, 0.0, 9.0, 9.0), fill(RED)));
        Some(rec.finish())
    };
    let root = node([0, 0, 50, 50], |_| {});
    root.set_list(content());
    let look = |changes: Changes| (changes.touched, changes.damage.is_empty());
    assert_eq!(look(root.sync(0)), (true, false));
    assert_eq!(look(root.sync(0)), (false, true));
    root.set_list(content());
    assert_eq!(look(root.sync(0)), (true, true));
}

#[test]
fn heights_decide_the_order_and_cast_shadows() {
    let (low, high) = (block([10, 10, 50, 50], RED), block([30, 30, 70, 70], BLUE));
    for (n, z) in [(&low, 8.0), (&high, 4.0)] {
        n.update(|p| {
            p.elevation = z;
            p.outline = Outline::Round { rect: Rect::new(0.0, 0.0, 40.0, 40.0), radius: 0.0, alpha: 1.0 };
        });
    }
    let root = node([0, 0, 100, 100], |rec| {
        rec.push(Op::ZOrder(true));
        rec.push(Op::Node(low.clone()));
        rec.push(Op::Node(high.clone()));
        rec.push(Op::ZOrder(false));
        rec.push(Op::Rect(Rect::new(90.0, 90.0, 95.0, 95.0), fill(GREEN)));
    });
    let (b, _) = frame(&root);
    assert_eq!((at(&b, 40, 40), at(&b, 60, 60), at(&b, 92, 92)), (0xffff0000, 0xff0000ff, 0xff00ff00));
    let shade = b.pixel(60, 71).unwrap();
    assert!(shade.r < 0.98 && shade.r > 0.5, "{shade:?}");
    low.update(|p| p.elevation = 0.0);
    let (b, damage) = frame(&root);
    assert_eq!(at(&b, 40, 40), 0xff0000ff);
    assert!(damage.contains(&IRect::new(5, 5, 55, 55)));
}

#[test]
fn layers_keep_their_picture() {
    let inner = block([0, 0, 10, 10], RED);
    let layer = node([20, 20, 60, 60], |rec| {
        rec.push(Op::Color(GREEN, crate::raster::BlendMode::SrcOver));
        rec.push(Op::Node(inner.clone()));
    });
    layer.update(|p| {
        p.layer = LayerType::Hardware;
        p.layer_paint.alpha = 0.5;
    });
    let root = node([0, 0, 100, 100], |rec| rec.push(Op::Node(layer.clone())));
    let (b, _) = frame(&root);
    assert_eq!((at(&b, 25, 25), at(&b, 50, 50), at(&b, 60, 60)), (0xffff7f7f, 0xff7fff7f, 0xffffffff));
    inner.update(|p| p.translation[0] = 5.0);
    let (b, damage) = frame(&root);
    assert_eq!(damage, IRect::new(20, 20, 35, 30));
    assert_eq!((at(&b, 22, 25), at(&b, 33, 25)), (0xff7fff7f, 0xffff7f7f));
}

#[test]
fn effects_see_the_whole_node() {
    let n = block([20, 20, 60, 60], RED);
    n.update(|p| {
        p.clip_to_bounds = false;
        let blur = ImageFilter::Blur { sigma_x: 3.0, sigma_y: 3.0, edge: TileMode::Decal, input: None };
        p.effect = Some(Arc::new(blur));
    });
    let root = node([0, 0, 100, 100], |rec| rec.push(Op::Node(n.clone())));
    let (b, _) = frame(&root);
    let edge = b.pixel(19, 40).unwrap();
    assert!(edge.g > 0.3 && edge.g < 0.8, "{edge:?}");
    assert_eq!(at(&b, 40, 40), 0xffff0000);
    n.update(|p| {
        p.effect = None;
        p.clip_to_bounds = true;
        p.stretch = Stretch { x: 0.0, y: 0.5, max: (0.0, 20.0) };
    });
    n.set_list(Some({
        let mut rec = Recorder::new(40, 40);
        rec.push(Op::Rect(Rect::new(0.0, 0.0, 40.0, 10.0), fill(BLUE)));
        rec.push(Op::Rect(Rect::new(0.0, 10.0, 40.0, 40.0), fill(GREEN)));
        rec.finish()
    }));
    let (b, _) = frame(&root);
    assert_eq!((at(&b, 40, 21), at(&b, 40, 34), at(&b, 40, 45)), (0xff0000ff, 0xff0000ff, 0xff00ff00));
}

#[test]
fn an_effect_looks_the_same_in_each_frame() {
    let content = |c: Color| {
        let mut rec = Recorder::new(50, 50);
        rec.push(Op::Rect(Rect::new(10.0, 10.0, 30.0, 30.0), fill(c)));
        Some(rec.finish())
    };
    let tree = |c: Color| {
        let blurred = node([10, 10, 60, 60], |_| {});
        blurred.set_list(content(c));
        let edge = TileMode::Decal;
        let blur = ImageFilter::Blur { sigma_x: 4.0, sigma_y: 4.0, edge, input: None };
        blurred.update(|p| p.effect = Some(Arc::new(blur)));
        let root = node([0, 0, 100, 100], |rec| rec.push(Op::Node(blurred.clone())));
        (root, blurred)
    };
    let pixels = |root: &Arc<Node>| frame(root).0.read().bytes().to_vec();
    let (root, blurred) = tree(RED);
    let first = pixels(&root);
    assert!((1..4).all(|_| pixels(&root) == first));
    crate::clear_caches();
    assert!((1..4).all(|_| pixels(&root) == first));
    blurred.set_list(content(BLUE));
    let blue = pixels(&tree(BLUE).0);
    assert!(first != blue && (1..4).all(|_| pixels(&root) == blue));
}

#[test]
fn projected_nodes_lie_on_the_receiver() {
    let ripple = node([-20, -20, 30, 30], |rec| {
        rec.push(Op::Circle(pt(25.0, 25.0), 25.0, fill(BLUE)));
    });
    ripple.update(|p| {
        p.project_backwards = true;
        p.clip_to_bounds = false;
    });
    let button = node([40, 40, 50, 50], |rec| {
        rec.push(Op::Node(ripple.clone()));
        rec.push(Op::Rect(Rect::new(0.0, 0.0, 4.0, 4.0), fill(RED)));
    });
    let background = block([0, 0, 100, 100], GREEN);
    background.update(|p| p.projection_receiver = true);
    let root = node([0, 0, 100, 100], |rec| {
        rec.push(Op::Node(background.clone()));
        rec.push(Op::Node(button.clone()));
    });
    let (b, _) = frame(&root);
    assert_eq!((at(&b, 42, 42), at(&b, 30, 45), at(&b, 5, 5)), (0xffff0000, 0xff0000ff, 0xff00ff00));
    ripple.update(|p| p.translation[0] = 1.0);
    let (_, damage) = frame(&root);
    assert!(damage.contains(&IRect::new(20, 20, 70, 70)), "{damage:?}");
    // It goes without a change of its own.
    let record = |color: Color| {
        let mut rec = Recorder::new(10, 10);
        rec.push(Op::Rect(Rect::new(2.0, 2.0, 4.0, 4.0), fill(color)));
        button.set_list(Some(rec.finish()));
        frame(&root).1
    };
    let damage = record(RED);
    assert!(damage.contains(&IRect::new(20, 20, 70, 70)), "{damage:?}");
    // Without a projected node a receiver is a node as any other.
    assert_eq!(record(BLUE), IRect::new(41, 41, 45, 45));
}

#[test]
fn turned_nodes_have_the_right_place() {
    let n = block([20, 20, 60, 40], RED);
    n.update(|p| p.rotation = 90.0);
    let root = node([0, 0, 100, 100], |rec| rec.push(Op::Node(n.clone())));
    let (b, _) = frame(&root);
    assert_eq!((at(&b, 40, 12), at(&b, 25, 30)), (0xffff0000, 0xffffffff));
    n.update(|p| {
        p.rotation = 0.0;
        p.rotation_y = 60.0;
    });
    let m = n.read(|p| p.matrix());
    assert!(m.has_perspective());
    let mid = m.map_point(pt(20.0, 10.0));
    assert!((mid - pt(40.0, 30.0)).length() < 1e-3);
}

#[test]
fn a_recorder_knows_its_state() {
    let mut r = Recorder::new(100, 50);
    r.push(Op::Save);
    r.push(Op::Concat(Matrix::scale(2.0, 2.0)));
    r.push(Op::ClipRect(Rect::new(0.0, 0.0, 10.0, 10.0), false));
    assert_eq!(r.local_clip(), Rect::new(0.0, 0.0, 10.0, 10.0));
    assert!(r.quick_reject(&Rect::new(11.0, 0.0, 12.0, 5.0)));
    r.push(Op::ClipPath(Arc::new(Path::from_rect(Rect::new(20.0, 0.0, 30.0, 10.0))), false));
    assert!(r.clip_is_empty());
    r.push(Op::Restore);
    assert_eq!((r.save_count(), r.local_clip()), (1, Rect::new(0.0, 0.0, 100.0, 50.0)));
    r.push(Op::Restore);
    let list = r.finish();
    assert_eq!(list.ops().len(), 5);
    assert_eq!(r.save_count(), 1);
}

#[test]
fn faded_edges_show_what_was_below() {
    let half = Paint::fill(Color::new(0.0, 0.0, 0.0, 0.5)).with_blend(crate::raster::BlendMode::DstOut);
    let root = node([0, 0, 100, 100], |rec| {
        rec.push(Op::Save);
        rec.push(Op::SaveBehind(Rect::new(0.0, 0.0, 100.0, 20.0)));
        assert_eq!(rec.save_count(), 3);
        rec.push(Op::Rect(Rect::new(0.0, 0.0, 50.0, 50.0), fill(RED)));
        rec.push(Op::RestoreBehind(2, Arc::new(half)));
        assert_eq!(rec.save_count(), 2);
    });
    let (b, _) = frame(&root);
    assert_eq!((at(&b, 70, 10), at(&b, 10, 30)), (0xffffffff, 0xffff0000));
    let c = b.pixel(10, 10).unwrap();
    assert!(c.r == 1.0 && (c.g - 0.5).abs() < 0.01, "{c:?}");
}

#[test]
fn states_between_raised_nodes() {
    let raised = block([60, 60, 80, 80], GREEN);
    raised.update(|p| p.elevation = 5.0);
    let root = node([0, 0, 100, 100], |rec| {
        rec.push(Op::Save);
        rec.push(Op::ZOrder(true));
        rec.push(Op::Save);
        rec.translate(30.0, 0.0);
        rec.push(Op::RestoreToCount(2));
        rec.push(Op::Rect(Rect::new(0.0, 0.0, 10.0, 10.0), fill(RED)));
        rec.push(Op::Node(raised.clone()));
        rec.push(Op::ZOrder(false));
        rec.push(Op::Restore);
    });
    let (b, _) = frame(&root);
    assert_eq!((at(&b, 5, 5), at(&b, 35, 5), at(&b, 70, 70)), (0xffff0000, 0xffffffff, 0xff00ff00));
}

#[test]
fn animators_run_without_the_app() {
    use crate::animation::{Curve, NodeAnimator, Property, Subject};
    use std::sync::atomic::{AtomicU32, Ordering};
    let child = block([0, 0, 10, 10], RED);
    let root = node([0, 0, 100, 100], |rec| rec.push(Op::Node(child.clone())));
    root.sync(0);
    let a = Arc::new(NodeAnimator::new(Subject::Property(Property::TranslationX), 50.0));
    a.time(|t| (t.duration, t.curve) = (100, Curve::Linear));
    let heard = Arc::new(AtomicU32::new(0));
    let count = heard.clone();
    a.set_listener(Some(Arc::new(move || _ = count.fetch_add(1, Ordering::Relaxed))));
    child.add_animator(a.clone());
    a.start(Some(&child));
    assert_eq!(child.read(|p| p.translation[0]), 50.0);
    const MS: i64 = 1_000_000;
    let first = root.sync(1000 * MS);
    assert!(first.animates && first.endings.0.is_empty());
    // The app moves the node, but this frame does not take it over.
    child.update(|p| (p.top, p.bottom) = (40, 50));
    let c = root.sync_animations(1050 * MS);
    assert!(c.animates);
    assert_eq!(c.pixels(IRect::new(0, 0, 100, 100)), IRect::new(0, 0, 35, 10));
    let last = root.sync(1100 * MS);
    assert!(!last.animates);
    last.endings.0.iter().for_each(|f| f());
    assert_eq!(heard.load(Ordering::Relaxed), 1);
    let b = Bitmap::new(ImageInfo::rgba(100, 100)).unwrap();
    Surface::new(&b).draw(|c| root.draw(c));
    assert_eq!((at(&b, 55, 45), at(&b, 45, 45), at(&b, 55, 5)), (0xffff0000, 0, 0));
    assert!(root.sync(1200 * MS).damage.is_empty());
}

#[test]
fn a_dark_theme_changes_light_content() {
    // A white background below a black sign, as two views of a list.
    let behind = block([0, 0, 100, 100], Color::WHITE);
    let sign = block([10, 10, 80, 80], Color::BLACK);
    let root = node([0, 0, 100, 100], |rec| {
        rec.push(Op::Node(behind.clone()));
        rec.push(Op::Node(sign.clone()));
    });
    let look = |changes: Changes| {
        let b = Bitmap::new(ImageInfo::rgba(100, 100)).unwrap();
        Surface::new(&b).draw(|c| root.draw(c));
        (at(&b, 5, 5), at(&b, 40, 40), changes.damage.is_empty())
    };
    assert_eq!(look(root.sync_dark(0)), (0xff1b1b1b, 0xffffffff, false));
    assert_eq!(look(root.sync_dark(0)), (0xff1b1b1b, 0xffffffff, true));
    // A view can refuse. It has to give its content again, as views do it.
    sign.update(|p| p.may_get_dark = false);
    let mut rec = Recorder::new(70, 70);
    rec.push(Op::Rect(Rect::new(0.0, 0.0, 70.0, 70.0), fill(Color::BLACK)));
    sign.set_list(Some(rec.finish()));
    assert_eq!(look(root.sync_dark(0)), (0xff1b1b1b, 0xff000000, false));
}

/// Numbers without a pattern.
struct Dice(u32);

impl Dice {
    fn roll(&mut self, most: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 16) % most
    }

    fn place(&mut self) -> f32 {
        self.roll(440) as f32 * 0.25 - 5.0
    }

    fn rect(&mut self) -> Rect {
        let (x, y) = (self.place(), self.place());
        Rect::new(x, y, x + 2.0 + self.roll(40) as f32, y + 2.0 + self.roll(40) as f32)
    }

    fn paint(&mut self) -> Arc<Paint> {
        let color = Color::from_argb(0x4040_4040 | self.roll(0xffff) << 16 | self.roll(0xffff));
        let paint = match self.roll(4) {
            0 => Paint::stroke(color, 1.0 + self.roll(7) as f32),
            _ => Paint::fill(color),
        };
        let modes = [BlendMode::SrcOver, BlendMode::SrcOver, BlendMode::Multiply, BlendMode::Clear];
        Arc::new(paint.with_blend(modes[self.roll(4) as usize]))
    }

    fn call(&mut self, picture: &Bitmap) -> Op {
        let layer = |p: LayerPaint| Arc::new(p);
        match self.roll(17) {
            0 | 1 => Op::Rect(self.rect(), self.paint()),
            2 => Op::Circle(pt(self.place(), self.place()), 1.0 + self.roll(20) as f32, self.paint()),
            3 => Op::Oval(self.rect(), self.paint()),
            4 => {
                let mut path = Path::new();
                path.move_to(pt(self.place(), self.place()));
                path.line_to(pt(self.place(), self.place())).line_to(pt(self.place(), self.place()));
                Op::Path(Arc::new(path), self.paint())
            }
            5 | 6 => Op::Save,
            7..=9 => Op::Restore,
            10 => Op::Concat(Matrix::translate(self.roll(20) as f32 - 10.0, self.roll(9) as f32 * 0.5)),
            11 => Op::Concat(Matrix::rotate(self.roll(40) as f32)),
            12 => Op::ClipRect(self.rect().outset(15.0, 15.0), false),
            13 => {
                let to = self.rect();
                let from = Rect::new(0.0, 0.0, 16.0, 16.0);
                Op::Bitmap { bitmap: picture.clone(), src: from, dst: to, paint: Arc::default() }
            }
            14 => Op::SaveLayer(None, layer(LayerPaint { alpha: 0.5, ..LayerPaint::default() })),
            15 => {
                let to = self.rect();
                let side = |low: f32, high: f32| {
                    vec![(0.0, low), (5.0, low + 1.0), (11.0, high - 1.0), (16.0, high)]
                };
                let grid = Grid { columns: side(to.left, to.right), rows: side(to.top, to.bottom) };
                Op::BitmapGrid { bitmap: picture.clone(), grid: Arc::new(grid), paint: Arc::default() }
            }
            _ => {
                let blur =
                    ImageFilter::Blur { sigma_x: 1.5, sigma_y: 1.5, edge: TileMode::Decal, input: None };
                let blur = LayerPaint { image_filter: Some(Arc::new(blur)), ..LayerPaint::default() };
                Op::SaveLayer(Some(self.rect().outset(20.0, 20.0)), layer(blur))
            }
        }
    }
}

#[test]
fn a_new_recording_damages_what_looks_different() {
    let picture = Bitmap::new(ImageInfo::rgba(16, 16)).unwrap();
    picture.erase(GREEN);
    let info = ImageInfo::rgba(100, 100);
    let all = IRect::new(0, 0, 100, 100);
    let mut spared = 0;
    for seed in 0..40 {
        let mut dice = Dice(seed * 7919 + 1);
        let root = Node::new("test");
        root.update(|p| [p.left, p.top, p.right, p.bottom] = [0, 0, 100, 100]);
        let shown = Bitmap::new(info).unwrap();
        let mut calls: Vec<Op> = (0..14).map(|_| dice.call(&picture)).collect();
        for step in 0..25 {
            let at = dice.roll(calls.len() as u32) as usize;
            match dice.roll(6) {
                0 => calls.insert(at, dice.call(&picture)),
                1 if calls.len() > 6 => drop(calls.remove(at)),
                2 => picture.erase(Color::from_argb(0xff00_0000 | dice.roll(0xffff))),
                // The same once more, which changes nothing.
                3 => {}
                _ => calls[at] = dice.call(&picture),
            }
            let mut recorder = Recorder::new(100, 100);
            calls.iter().for_each(|op| recorder.push(op.clone()));
            root.set_list(Some(recorder.finish()));
            let damage = root.sync(0).pixels(all);
            // A new target gets everything once.
            if step == 0 {
                draw_part(&root, &shown, all);
            } else if !damage.is_empty() {
                draw_part(&root, &shown, damage);
            }
            let whole = Bitmap::new(info).unwrap();
            draw_part(&root, &whole, all);
            spared += usize::from(damage != all);
            let (a, b) = (shown.read(), whole.read());
            for (i, (a, b)) in a.bytes().iter().zip(b.bytes()).enumerate() {
                let (x, y) = (i / 4 % 100, i / 400);
                // A blur adds up in another order for a part.
                assert!(a.abs_diff(*b) <= 2, "seed {seed}, step {step}, {x},{y}: {a} {b}, damage {damage:?}");
            }
        }
    }
    assert!(spared > 300, "only {spared} of 1000 frames drew less than all");
}

/// Draws a part of a tree on what is there.
fn draw_part(root: &Arc<Node>, to: &Bitmap, part: IRect) {
    let mut c = Painter::new(to.info(), part);
    c.draw_color(Color::WHITE, BlendMode::Src);
    root.draw(&mut c);
    c.draw_on(to, part);
}

impl Dice {
    fn change(&mut self, p: &mut Properties) {
        match self.roll(14) {
            0..=2 => p.translation = [self.roll(30) as f32 - 15.0, self.roll(30) as f32 * 0.5, 0.0],
            3 => p.rotation = self.roll(90) as f32,
            4 => p.scale = [0.3 + self.roll(12) as f32 * 0.1; 2],
            5 => (p.alpha, p.overlapping) = (self.roll(5) as f32 * 0.25, true),
            6 => p.clip_to_bounds = self.roll(2) == 0,
            7 => {
                p.elevation = self.roll(3) as f32 * 3.0;
                let rect = Rect::new(0.0, 0.0, 20.0, 20.0);
                p.outline = Outline::Round { rect, radius: 4.0, alpha: 1.0 };
            }
            8 => {
                let edge = TileMode::Decal;
                let blur = ImageFilter::Blur { sigma_x: 1.5, sigma_y: 1.5, edge, input: None };
                p.effect = (self.roll(3) == 0).then(|| Arc::new(blur));
            }
            9 => p.projection_receiver = self.roll(3) > 0,
            10 => p.project_backwards = self.roll(3) == 0,
            11 => p.layer = [LayerType::None, LayerType::Hardware][self.roll(2) as usize],
            _ => {
                let to = [self.roll(40) as i32, self.roll(40) as i32];
                let size = 15 + self.roll(40) as i32;
                [p.left, p.top, p.right, p.bottom] = [to[0], to[1], to[0] + size, to[1] + size];
            }
        }
    }

    /// Records a node with the children that have it as their parent.
    fn record(&mut self, at: usize, nodes: &[Arc<Node>], parents: &[usize], picture: &Bitmap) {
        let mut recorder = Recorder::new(100, 100);
        for child in (1..nodes.len()).filter(|c| parents[*c] == at) {
            (0..self.roll(4)).for_each(|_| recorder.push(self.call(picture)));
            let is_raised = self.roll(3) == 0;
            if is_raised {
                recorder.push(Op::ZOrder(true));
            }
            if self.roll(8) > 0 {
                recorder.push(Op::Node(nodes[child].clone()));
            }
            if is_raised {
                recorder.push(Op::ZOrder(false));
            }
        }
        (0..self.roll(4)).for_each(|_| recorder.push(self.call(picture)));
        nodes[at].set_list(Some(recorder.finish()));
    }
}

#[test]
fn a_changed_tree_damages_what_looks_different() {
    const NODES: usize = 8;
    let picture = Bitmap::new(ImageInfo::rgba(16, 16)).unwrap();
    picture.erase(GREEN);
    let info = ImageInfo::rgba(100, 100);
    let all = IRect::new(0, 0, 100, 100);
    let mut spared = 0;
    for seed in 0..60 {
        let mut dice = Dice(seed * 104_729 + 7);
        let nodes: Vec<_> = (0..NODES).map(|_| Node::new("test")).collect();
        let mut parents: Vec<_> = (0..NODES).map(|i| dice.roll(i.max(1) as u32) as usize).collect();
        for (i, n) in nodes.iter().enumerate() {
            let [x, y] = if i == 0 { [0, 0] } else { [0, 1].map(|_| dice.roll(40) as i32) };
            let size = if i == 0 { 100 } else { 15 + dice.roll(40) as i32 };
            n.update(|p| [p.left, p.top, p.right, p.bottom] = [x, y, x + size, y + size]);
            dice.record(i, &nodes, &parents, &picture);
        }
        let shown = Bitmap::new(info).unwrap();
        for step in 0..20 {
            let at = dice.roll(NODES as u32) as usize;
            match dice.roll(6) {
                0 | 1 => dice.record(at, &nodes, &parents, &picture),
                // It goes to another node.
                2 if at > 0 => {
                    let old = std::mem::replace(&mut parents[at], dice.roll(at as u32) as usize);
                    [old, parents[at]].iter().for_each(|n| dice.record(*n, &nodes, &parents, &picture));
                }
                _ => nodes[at.max(1)].update(|p| dice.change(p)),
            }
            let damage = nodes[0].sync(0).pixels(all);
            if step == 0 {
                draw_part(&nodes[0], &shown, all);
            } else if !damage.is_empty() {
                draw_part(&nodes[0], &shown, damage);
            }
            let whole = Bitmap::new(info).unwrap();
            draw_part(&nodes[0], &whole, all);
            spared += usize::from(damage != all);
            let (a, b) = (shown.read(), whole.read());
            for (i, (a, b)) in a.bytes().iter().zip(b.bytes()).enumerate() {
                let (x, y) = (i / 4 % 100, i / 400);
                // Blurs of blurs add up in another order for a part.
                assert!(a.abs_diff(*b) <= 4, "seed {seed}, step {step}, {x},{y}: {a} {b}, damage {damage:?}");
            }
        }
    }
    assert!(spared > 300, "only {spared} of 1200 frames drew less than all");
}

#[test]
fn a_new_number_does_not_damage_the_rest() {
    let root = node([0, 0, 100, 100], |_| {});
    let record = |color: Color, moved: f32| {
        let mut rec = Recorder::new(100, 100);
        rec.push(Op::Color(Color::WHITE, BlendMode::SrcOver));
        rec.push(Op::Save);
        rec.push(Op::Concat(Matrix::translate(moved, 0.0)));
        rec.push(Op::Rect(Rect::new(10.0, 10.0, 20.0, 20.0), fill(color)));
        rec.push(Op::Restore);
        rec.push(Op::Rect(Rect::new(50.0, 50.0, 60.0, 60.0), fill(BLUE)));
        root.set_list(Some(rec.finish()));
        root.sync(0).pixels(IRect::new(0, 0, 100, 100))
    };
    assert_eq!(record(RED, 0.0), IRect::new(0, 0, 100, 100));
    assert!(record(RED, 0.0).is_empty());
    assert_eq!(record(GREEN, 0.0), IRect::new(9, 9, 21, 21));
    // Where it was and where it is.
    assert_eq!(record(GREEN, 5.0), IRect::new(9, 9, 26, 21));
}
