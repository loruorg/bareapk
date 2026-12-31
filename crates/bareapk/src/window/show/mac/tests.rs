//! Core Animation draws the layers into memory, as the window server draws them on the screen.

use std::{
    cell::Cell,
    ptr::NonNull,
    time::{Duration, Instant},
};

use objc2::runtime::ProtocolObject;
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
    /// None on a computer without a graphics device.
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
        Some(Self { root, sign, looks: Cell::new(0), texture, device })
    }

    /// The colour of points, counted from the corner with the sign.
    fn look(&self, points: &[(usize, usize)]) -> Vec<[u8; 3]> {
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
            assert!(Instant::now() < end, "the sign is in no corner: {corners:?}");
            std::thread::sleep(Duration::from_millis(10));
        };
        // Everything else can come after the sign.
        std::thread::sleep(Duration::from_millis(50));
        renderer.setLayer(None);
        let color = self.colors();
        points.iter().map(|&(x, y)| color(x, if upside_down { SIDE - 1 - y } else { y })).collect()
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
    let Some(wall) = Wall::new() else {
        eprintln!("skipped: this Mac has no graphics device");
        return;
    };
    let mut layer = Layer::inside(&wall.root, 1.0);
    let mut colors = [[200, 100, 50], [10, 220, 30], [240, 240, 20], [90, 90, 90]];
    let points = [(18, 10), (45, 10), (18, 45), (45, 45)];
    let near = |a: &[[u8; 3]], b: &[[u8; 3]]| {
        a.iter().flatten().zip(b.iter().flatten()).all(|(a, b)| a.abs_diff(*b) < 6)
    };
    let stride = PLACE.width as usize * PIXEL;
    let pixels = quarters(colors);
    layer.show(&FrameView::new(PLACE.width, PLACE.height, stride, &pixels), PLACE, (64, 64)).unwrap();
    let got = wall.look(&points);
    assert!(near(&got, &colors), "{got:?}");

    // Only the part that is named changes, in both pieces of memory.
    for (quarter, color) in [(3, [250, 0, 0]), (0, [0, 0, 0]), (3, [1, 250, 250])] {
        colors[quarter] = color;
        let (x, y) = (quarter as i32 % 2 * 16, quarter as i32 / 2 * 20);
        let damage = Bounds { left: x, top: y, right: x + 16, bottom: y + 20 };
        let pixels = quarters(colors);
        let frame = FrameView { damage, ..FrameView::new(PLACE.width, PLACE.height, stride, &pixels) };
        layer.show(&frame, PLACE, (64, 64)).unwrap();
        let got = wall.look(&points);
        assert!(near(&got, &colors), "{got:?}");
        layer.rest();
    }
}
