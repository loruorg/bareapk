//! Effects on whole pictures and masks: blur, light on edges, shadows.

pub(crate) mod blur;
pub(crate) mod image;
pub(crate) mod mask;
pub(crate) mod shadow;

pub use image::ImageFilter;
pub use mask::{BlurStyle, MaskFilter, extract_alpha};
pub use shadow::{Light, clear_shadows};

/// Turns the radius of Android's blur functions into the standard deviation.
pub fn sigma_of_radius(radius: f32) -> f32 {
    if radius > 0.0 { 0.57735 * radius + 0.5 } else { 0.0 }
}
