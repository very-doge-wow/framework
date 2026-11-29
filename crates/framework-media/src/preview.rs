use crate::MediaError;
use crate::compositor::{Compositor, LayerBox};
use framework_core::{Project, Time};

/// A tightly packed 8-bit RGBA image.
#[derive(Debug, Clone, PartialEq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    /// The clips drawn into the frame, bottom first.
    pub layers: Vec<LayerBox>,
}

/// Renders single timeline frames for the editor preview, keeping decoders
/// open between calls so that scrubbing and playback stay cheap.
pub struct PreviewRenderer {
    compositor: Compositor,
}

impl PreviewRenderer {
    pub fn new(width: u32, height: u32) -> Self {
        let width = width.max(2) & !1;
        let height = height.max(2) & !1;
        Self {
            compositor: Compositor::new(width, height),
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.compositor.size()
    }

    /// Renders the frame visible at timeline time `t`.
    pub fn render(&mut self, project: &Project, t: Time) -> Result<RgbaImage, MediaError> {
        let (width, height) = self.size();
        let pixels = self.compositor.render(project, t, |_| true)?.to_vec();
        Ok(RgbaImage {
            width,
            height,
            pixels,
            layers: self.compositor.boxes().to_vec(),
        })
    }
}
