use std::sync::Arc;

use super::{Gpu, open};
use crate::device::{
    Attachment, Clear, Description, Device, Kind, Rect, Region, Target, Texture, next_target_number,
};
use crate::pixels::format::{Base, Format};

const SIZE: u32 = 4;

fn picture(gpu: &Arc<Gpu>) -> Arc<dyn Texture> {
    let description = Description {
        kind: Kind::D2,
        format: Format::Rgba8,
        width: SIZE,
        height: SIZE,
        depth: 1,
        levels: 1,
        samples: 1,
        target: true,
        storage: false,
    };
    gpu.texture(description).expect("memory for a picture")
}

fn target(picture: &Arc<dyn Texture>) -> Target {
    let texture = picture.clone();
    let color = Attachment { texture, level: 0, layer: 0, layers: 1, base: Base::Rgba };
    let number = next_target_number();
    Target { colors: vec![Some(color)], width: SIZE, height: SIZE, samples: 1, number, ..Target::default() }
}

#[test]
fn a_wrong_command_costs_no_other_draw_after_the_first_time() {
    let Some(gpu) = open(std::env::var("BAREAPK_GL").ok().as_deref()) else {
        eprintln!("no graphics card, so nothing is tested");
        return;
    };
    let (good, bad) = (picture(&gpu), picture(&gpu));
    let (good_target, bad_target) = (target(&good), target(&bad));
    let whole = Region { level: 0, at: [0; 3], size: [SIZE, SIZE, 1] };
    for red in [0.2f32, 0.4, 0.6, 0.8, 1.0] {
        let mut clear = Clear { area: Rect::new(0, 0, SIZE as i32, SIZE as i32), ..Clear::default() };
        clear.colors[0] = Some(([red.to_bits(), 0, 0, 1f32.to_bits()], 15));
        gpu.clear(&good_target, &clear);
        {
            let mut work = gpu.work.lock();
            work.part(&gpu);
            let pass = work.pass(&gpu, &bad_target, None, None, false).expect("a pass");
            // No card takes this one.
            pass.pass.set_viewport(-1e9, 0.0, 1.0, 1.0, 0.0, 1.0);
            work.part(&gpu);
        }
        let first = good.read(whole)[0];
        assert!(!gpu.take_errors().is_empty(), "the card has seen the wrong command");
        if red > 0.2 {
            assert_eq!(first, (red * 255.0).round() as u8);
        }
    }
}
