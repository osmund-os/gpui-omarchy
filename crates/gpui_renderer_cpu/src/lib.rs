//! Draws GPUI scenes on the processor, for machines without a GPU driver.
//!
//! A software Vulkan driver runs a shader for every pixel of every frame. Nearly all of a window is flat
//! color, which the processor can write at memory speed, so this fills it directly and works out only the
//! pixels that need it: glyphs, corners and images. It draws the parts of the window that changed.
mod atlas;
mod color;
mod damage;
#[cfg(any(test, feature = "headless-renderer"))]
mod headless;
mod paint;
mod plan;
mod renderer;
mod shape;

pub use atlas::CpuAtlas;
pub use damage::Rect;
#[cfg(any(test, feature = "headless-renderer"))]
pub use headless::CpuHeadlessRenderer;
pub use renderer::{CpuRenderer, Damage};

#[cfg(test)]
mod tests;
