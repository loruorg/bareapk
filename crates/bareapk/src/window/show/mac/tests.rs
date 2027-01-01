//! Core Animation draws the layers into memory, as the window server draws them on the screen.

use std::{
    cell::Cell,
    ptr::NonNull,
    time::{Duration, Instant},
};

use objc2::{msg_send, runtime::ProtocolObject};
use objc2_metal::{
    MTLCommandBuffer, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLOrigin, MTLPixelFormat,
    MTLRegion, MTLSize, MTLStorageMode, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use objc2_quartz_core::CARenderer;

use super::*;

const SIDE: usize = 64;
const PLACE: Place = Place { left: 16, top: 8, width: 32, height: 40 };

/// Far more than a slow graphics device needs for a picture.
const PATIENCE: Duration = Duration::from_secs(10);

struct Wall {
    root: Retained<CALayer>,
    /// It says in which corner the texture begins, and that a picture is ready.
    sign: Retained<CALayer>,
    looks: Cell<usize>,
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect { origin: CGPoint { x, y }, size: CGSize { width, height } }
}

impl Wall {
    /// None on a computer without a graphics device that draws layers into memory. Those of virtual computers do not.
    fn new() -> Option<Self> {
        let device = MTLCreateSystemDefaultDevice()?;
        // SAFETY: the format and the sizes are allowed for textures.
        let wanted = unsafe {
            let format = MTLPixelFormat::RGBA8Unorm;
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                format, SIDE, SIDE, false,
            )
        };
        wanted.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        wanted.setStorageMode(MTLStorageMode::Shared);
        let texture = device.newTextureWithDescriptor(&wanted)?;
        // The view of a window has its first row at the top.
        let root = CALayer::new();
        root.setGeometryFlipped(true);
        root.setFrame(rect(0.0, 0.0, SIDE as f64, SIDE as f64));
        let sign = CALayer::new();
        sign.setFrame(rect(0.0, 0.0, 4.0, 4.0));
        root.addSublayer(&sign);
        let own = Self { root, sign, looks: Cell::new(0), texture, device };
        match own.try_to_look(&[]) {
            Ok(_) => Some(own),
            Err([[0, 0, 0], [0, 0, 0]]) => None,
            Err(corners) => panic!("the sign is in no corner: {corners:?}"),
        }
    }

    fn look(&self, points: &[(usize, usize)]) -> Vec<[u8; 3]> {
        self.try_to_look(points).expect("the sign is in a corner")
    }

    /// The colour of points, counted from the corner with the sign. The error has the colours of the corners without it.
    fn try_to_look(&self, points: &[(usize, usize)]) -> Result<Vec<[u8; 3]>, [[u8; 3]; 2]> {
        // Red and blue in turn, so the sign of the last look is no sign for this one.
        let is_red = self.looks.replace(self.looks.get() + 1) % 2 == 1;
        CATransaction::setDisableActions(true);
        let (red, blue) = if is_red { (1.0, 0.0) } else { (0.0, 1.0) };
        self.sign.setBackgroundColor(Some(&CGColor::new_srgb(red, 0.0, blue, 1.0)));
        CATransaction::flush();
        // SAFETY: the texture is a target for drawing, and no time stamp is allowed.
        let renderer = unsafe {
            let renderer = CARenderer::rendererWithMTLTexture_options(&self.texture, None);
            renderer.setLayer(Some(&self.root));
            renderer.setBounds(self.root.bounds());
            renderer
                .beginFrameAtTime_timeStamp(objc2_quartz_core::CACurrentMediaTime(), std::ptr::null_mut());
            renderer
        };
        renderer.addUpdateRect(renderer.bounds());
        renderer.render();
        renderer.endFrame();
        let orders = self.device.newCommandQueue().and_then(|queue| queue.commandBuffer()).unwrap();
        orders.commit();
        orders.waitUntilCompleted();
        let is_sign = |[r, g, b]: [u8; 3]| {
            let (on, off) = if is_red { (r, b) } else { (b, r) };
            on > 200 && g < 60 && off < 60
        };
        // The renderer has a queue of its own that nobody can wait for.
        let end = Instant::now() + PATIENCE;
        let upside_down = loop {
            let color = self.colors();
            let corners = [color(1, 1), color(1, SIDE - 2)];
            if let Some(corner) = corners.iter().position(|color| is_sign(*color)) {
                break corner == 1;
            }
            if Instant::now() > end {
                return Err(corners);
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        // Everything else can come after the sign.
        std::thread::sleep(Duration::from_millis(50));
        renderer.setLayer(None);
        let color = self.colors();
        Ok(points.iter().map(|&(x, y)| color(x, if upside_down { SIDE - 1 - y } else { y })).collect())
    }

    /// The colours of the texture as they are now.
    fn colors(&self) -> impl Fn(usize, usize) -> [u8; 3] + use<> {
        let mut pixels = vec![[0u8; 4]; SIDE * SIDE];
        let all = MTLRegion {
            origin: MTLOrigin { x: 0, y: 0, z: 0 },
            size: MTLSize { width: SIDE, height: SIDE, depth: 1 },
        };
        // SAFETY: the memory has place for all rows.
        unsafe {
            let to = NonNull::new(pixels.as_mut_ptr().cast()).unwrap();
            self.texture.getBytes_bytesPerRow_fromRegion_mipmapLevel(to, SIDE * PIXEL, all, 0);
        }
        move |x, y| {
            let [r, g, b, _] = pixels[y * SIDE + x];
            [r, g, b]
        }
    }
}

/// The colours of points in the memory that the window server gets.
fn stored(layer: &Layer, points: &[(usize, usize)]) -> Vec<[u8; 3]> {
    let surface = &layer.buffers[layer.turn].as_ref().unwrap().surface;
    // SAFETY: no pointer for a counter is allowed.
    assert_eq!(unsafe { surface.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()) }, 0);
    let (start, stride) = (surface.base_address().cast::<u8>(), surface.bytes_per_row());
    let color = |(x, y): &(usize, usize)| {
        let at = (y - PLACE.top as usize) * stride + (x - PLACE.left as usize) * PIXEL;
        // SAFETY: the point lies in the picture, and the surface is locked.
        let [r, g, b, _] = unsafe { start.as_ptr().add(at).cast::<[u8; PIXEL]>().read() };
        [r, g, b]
    };
    let colors = points.iter().map(color).collect();
    // SAFETY: as for `lock`.
    unsafe { surface.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()) };
    colors
}

/// A picture with another colour in each quarter.
fn quarters(colors: [[u8; 3]; 4]) -> Vec<u8> {
    let quarter = |x: u32, y: u32| usize::from(x >= PLACE.width / 2) + 2 * usize::from(y >= PLACE.height / 2);
    let points = (0..PLACE.height).flat_map(|y| (0..PLACE.width).map(move |x| (x, y)));
    points
        .flat_map(|(x, y)| {
            let [r, g, b] = colors[quarter(x, y)];
            [r, g, b, 255]
        })
        .collect()
}

#[test]
fn a_picture_is_upright_and_has_its_colours() {
    let wall = Wall::new();
    if wall.is_none() {
        eprintln!(
            "skipped: the graphics device of this Mac draws no layers, so only their memory is checked"
        );
    }
    let root = wall.as_ref().map_or_else(CALayer::new, |wall| wall.root.clone());
    let mut layer = Layer::inside(&root, 1.0);
    let mut colors = [[200, 100, 50], [10, 220, 30], [240, 240, 20], [90, 90, 90]];
    let points = [(18, 10), (45, 10), (18, 45), (45, 45)];
    let near = |a: &[[u8; 3]], b: &[[u8; 3]]| {
        a.iter().flatten().zip(b.iter().flatten()).all(|(a, b)| a.abs_diff(*b) < 6)
    };
    let check = |layer: &Layer, colors: &[[u8; 3]]| {
        assert_eq!(stored(layer, &points), colors);
        if let Some(wall) = &wall {
            let got = wall.look(&points);
            assert!(near(&got, colors), "{got:?}");
        }
    };
    let stride = PLACE.width as usize * PIXEL;
    let pixels = quarters(colors);
    layer.show(&FrameView::new(PLACE.width, PLACE.height, stride, &pixels), PLACE, (64, 64)).unwrap();
    check(&layer, &colors);

    // Only the part that is named changes, in both pieces of memory.
    for (quarter, color) in [(3, [250, 0, 0]), (0, [0, 0, 0]), (3, [1, 250, 250])] {
        colors[quarter] = color;
        let (x, y) = (quarter as i32 % 2 * 16, quarter as i32 / 2 * 20);
        let damage = Bounds { left: x, top: y, right: x + 16, bottom: y + 20 };
        let pixels = quarters(colors);
        let frame = FrameView { damage, ..FrameView::new(PLACE.width, PLACE.height, stride, &pixels) };
        layer.show(&frame, PLACE, (64, 64)).unwrap();
        check(&layer, &colors);
        layer.rest();
    }
}

#[test]
fn a_larger_picture_gets_the_size_of_its_place() {
    let mut layer = Layer::inside(&CALayer::new(), 1.0);
    let mut colors = [[200, 100, 50], [10, 220, 30], [240, 240, 20], [90, 90, 90]];
    let points = [(18, 10), (45, 10), (18, 45), (45, 45)];
    let (width, height) = (PLACE.width * 2, PLACE.height * 2);
    let stride = width as usize * PIXEL;
    for turn in 0..3 {
        // Each pixel twice in both directions.
        let small = quarters(colors);
        let rows = small.chunks(PLACE.width as usize * PIXEL);
        let wide =
            rows.map(|row| row.as_chunks::<PIXEL>().0.iter().flat_map(|p| [*p; 2]).flatten().collect());
        let pixels: Vec<u8> = wide.flat_map(|row: Vec<u8>| [row.clone(), row].concat()).collect();
        let damage = Bounds { left: 0, top: 0, right: width as i32 / 2, bottom: height as i32 / 2 };
        let all = FrameView::new(width, height, stride, &pixels);
        let frame = if turn == 0 { all } else { FrameView { damage, ..all } };
        layer.show(&frame, PLACE, (64, 64)).unwrap();
        assert_eq!(layer.buffers[layer.turn].as_ref().unwrap().size, (PLACE.width, PLACE.height));
        assert_eq!(stored(&layer, &points), colors);
        colors[0][turn] ^= 0xff;
    }
    // The window has another size, so the picture has to come again.
    assert!(layer.moved(Place { width: 40, height: 50, ..PLACE }, (64, 64), 1.0));
    assert!(!layer.moved(PLACE, (64, 64), 1.0));
}

#[test]
fn the_window_keeps_no_layer_of_a_card() {
    let root = CALayer::new();
    // SAFETY: nobody else knows the layer.
    let count = || unsafe { root.sublayers() }.map_or(0, |l| l.len());
    drop(Layer::inside(&root, 1.0));
    assert_eq!(count(), 0, "a layer stays when the card takes its place");

    let other = CALayer::new();
    let class = AnyClass::get(c"CAMetalLayer").expect("Core Animation has it");
    // SAFETY: `new` gives an object of this class, which is a kind of layer.
    let card: Retained<CALayer> = unsafe { msg_send![class, new] };
    root.addSublayer(&other);
    root.addSublayer(&card);
    let _own = Layer::inside(&root, 1.0);
    assert!(card.superlayer().is_none() && other.superlayer().is_some());
    assert_eq!(count(), 2);
}
