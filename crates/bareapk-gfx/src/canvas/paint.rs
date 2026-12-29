//! How a shape is drawn.

use std::sync::Arc;

use crate::color::{Color, ColorFilter};
use crate::filter::{MaskFilter, sigma_of_radius};
use crate::path::{PathEffect, Stroke};
use crate::raster::BlendMode;
use crate::shader::Shader;
use crate::shader::runtime::RuntimeEffect;

/// `Paint.Style`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    #[default]
    Fill,
    Stroke,
    FillAndStroke,
}

/// How new colours meet old ones.
#[derive(Clone, Debug)]
pub enum Blender {
    Mode(BlendMode),
    /// `RuntimeXfermode`: a program.
    Program(Arc<RuntimeEffect>),
}

impl Default for Blender {
    fn default() -> Blender {
        Blender::Mode(BlendMode::SrcOver)
    }
}

/// `Paint.setShadowLayer`: a blurred copy below, moved and in one colour.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowLayer {
    pub sigma: f32,
    pub dx: f32,
    pub dy: f32,
    pub color: Color,
}

impl ShadowLayer {
    /// `None` when the radius is zero, which removes a shadow.
    pub fn new(radius: f32, dx: f32, dy: f32, color: Color) -> Option<ShadowLayer> {
        (radius > 0.0).then(|| ShadowLayer { sigma: sigma_of_radius(radius), dx, dy, color })
    }
}

/// `android.graphics.Paint` without the parts for text.
#[derive(Clone, Debug)]
pub struct Paint {
    /// In sRGB, also outside of 0 to 1. With a shader only its alpha counts.
    pub color: Color,
    pub style: Style,
    pub stroke: Stroke,
    pub anti_alias: bool,
    pub filter_bitmap: bool,
    pub blender: Blender,
    pub shader: Option<Arc<Shader>>,
    pub color_filter: Option<Arc<ColorFilter>>,
    pub mask_filter: Option<MaskFilter>,
    pub path_effect: Option<Arc<PathEffect>>,
    pub shadow: Option<ShadowLayer>,
}

impl Default for Paint {
    fn default() -> Paint {
        Paint {
            color: Color::BLACK,
            style: Style::Fill,
            stroke: Stroke { width: 0.0, ..Stroke::default() },
            anti_alias: false,
            filter_bitmap: true,
            blender: Blender::default(),
            shader: None,
            color_filter: None,
            mask_filter: None,
            path_effect: None,
            shadow: None,
        }
    }
}

impl Paint {
    /// An anti-aliased fill with one colour.
    pub fn fill(color: Color) -> Paint {
        Paint { color, anti_alias: true, ..Paint::default() }
    }

    /// An anti-aliased line with one colour.
    pub fn stroke(color: Color, width: f32) -> Paint {
        let stroke = Stroke { width, ..Stroke::default() };
        Paint { color, anti_alias: true, style: Style::Stroke, stroke, ..Paint::default() }
    }

    pub fn with_shader(shader: Shader) -> Paint {
        Paint { shader: Some(Arc::new(shader)), anti_alias: true, ..Paint::default() }
    }

    pub fn with_blend(mut self, mode: BlendMode) -> Paint {
        self.blender = Blender::Mode(mode);
        self
    }

    /// True when the paint surely changes nothing.
    pub fn draws_nothing(&self) -> bool {
        let clear = self.color.a <= 0.0 && self.shadow.is_none_or(|s| s.color.a <= 0.0);
        match &self.blender {
            Blender::Mode(BlendMode::Dst) => true,
            Blender::Mode(m) => {
                clear
                    && m.transparent_keeps_dst()
                    && self.color_filter.as_ref().is_none_or(|f| f.color(Color::TRANSPARENT).a <= 0.0)
            }
            Blender::Program(_) => false,
        }
    }
}
