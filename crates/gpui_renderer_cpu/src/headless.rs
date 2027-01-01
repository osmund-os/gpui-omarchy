use crate::{CpuRenderer, Damage};
use anyhow::{Result, ensure};
use gpui::{
    BgraImage, DevicePixels, PlatformAtlas, PlatformHeadlessRenderer, Scene, Size, TrimLevel,
};
use std::rc::Rc;

/// Draws scenes without a window, for tests and measurements.
#[derive(Default)]
pub struct CpuHeadlessRenderer {
    renderer: CpuRenderer,
    pixels: Vec<u32>,
}

impl CpuHeadlessRenderer {
    /// A renderer with its own atlas.
    pub fn new() -> Self {
        Self::default()
    }

    /// Draws a frame over the last one and returns what it repainted.
    pub fn draw(&mut self, scene: &Scene, size: Size<DevicePixels>) -> Result<Damage> {
        ensure!(size.width.0 > 0 && size.height.0 > 0, "can't draw {size:?}");
        let damage = self.renderer.prepare(scene, size);
        let (width, height) = (size.width.0 as usize, size.height.0 as usize);
        self.pixels.resize(width * height, 0);
        self.renderer.paint(&mut self.pixels, width, &damage);
        Ok(damage)
    }

    /// The last frame's pixels, premultiplied.
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }
}

impl PlatformHeadlessRenderer for CpuHeadlessRenderer {
    fn render_scene_to_image(
        &mut self,
        scene: &Scene,
        size: Size<DevicePixels>,
    ) -> Result<BgraImage> {
        self.draw(scene, size)?;
        let bytes = self
            .pixels
            .iter()
            .flat_map(|pixel| pixel.to_le_bytes())
            .collect();
        BgraImage::from_premultiplied_bgra(size.width.0 as u32, size.height.0 as u32, bytes)
    }

    fn render_scene(&mut self, scene: &Scene, size: Size<DevicePixels>) -> Result<()> {
        self.draw(scene, size).map(drop)
    }

    fn sprite_atlas(&self) -> Rc<dyn PlatformAtlas> {
        self.renderer.sprite_atlas()
    }

    fn trim_memory(&mut self, level: TrimLevel) {
        self.renderer.trim_memory(level);
    }
}
