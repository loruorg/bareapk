/// What the device says about its screen. Lengths are pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenState {
    /// Width and height of the device held upright.
    pub upright: (i32, i32),
    /// Width and height as it is held now.
    pub size: (i32, i32),
    /// Left, top, right and bottom of what the bar for the buttons and the hole for the camera leave.
    pub free: (i32, i32, i32, i32),
    /// Quarters by which the device is turned.
    pub rotation: i32,
    /// Dots per inch in the steps of Android.
    pub density: u32,
    /// Real dots per inch, across and down.
    pub dots: (f32, f32),
    /// All rates that it can have.
    pub rates: Vec<f32>,
    /// The one that it has, counted from 0.
    pub rate: usize,
    /// Left, top, right and bottom of the rectangle around the camera, on the device held upright.
    pub hole: Option<(i32, i32, i32, i32)>,
    /// What the hole takes on the left, above, on the right and below, as the device is held now.
    pub hole_insets: [i32; 4],
    /// Radius of its corners.
    pub corner_radius: i32,
    /// `Display.HdrCapabilities.HDR_TYPE_*`.
    pub hdr: Vec<i32>,
    /// It shows more colours than sRGB has.
    pub is_wide_color: bool,
    /// From 0 to 1.
    pub brightness: f32,
    /// It shows something.
    pub is_on: bool,
}

impl ScreenState {
    /// A screen about which nobody says more than this.
    pub fn plain(upright: (i32, i32), density: u32, rate: f32) -> Self {
        Self {
            upright,
            size: upright,
            free: (0, 0, upright.0, upright.1),
            rotation: 0,
            density,
            dots: (density as f32, density as f32),
            rates: vec![rate],
            rate: 0,
            hole: None,
            hole_insets: [0; 4],
            corner_radius: 0,
            hdr: Vec::new(),
            is_wide_color: false,
            brightness: 0.5,
            is_on: true,
        }
    }
}
