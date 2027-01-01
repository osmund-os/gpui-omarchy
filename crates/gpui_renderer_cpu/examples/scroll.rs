//! How long frames of a scrolling list take on a phone's screen, whole and when little changed.
use gpui::{
    AtlasKey, Bounds, ContentMask, Corners, DevicePixels, FontId, GlyphId, MonochromeSprite,
    PlatformHeadlessRenderer, Point, Quad, RenderGlyphParams, ScaledPixels, Scene,
    SpriteAnimationId, TransformationMatrix, hsla, point, px, size,
};
use gpui_renderer_cpu::CpuHeadlessRenderer;
use gpui_renderer_wgpu::{HeadlessBackend, WgpuHeadlessRenderer};
use std::{borrow::Cow, time::Instant};

const WIDTH: f32 = 1440.;
const HEIGHT: f32 = 3120.;
const ROW: f32 = 144.;

fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
    Bounds {
        origin: point(ScaledPixels(x), ScaledPixels(y)),
        size: size(ScaledPixels(width), ScaledPixels(height)),
    }
}

fn list(renderer: &dyn PlatformHeadlessRenderer, scroll: f32, lit: bool) -> Scene {
    let content_mask = ContentMask {
        bounds: bounds(0., 0., WIDTH, HEIGHT),
    };
    let fill = |area, color| Quad {
        bounds: area,
        content_mask,
        background: gpui::Background::from(color),
        ..Quad::default()
    };
    let atlas = renderer.sprite_atlas();
    let mut scene = Scene::default();
    scene.insert_primitive(fill(content_mask.bounds, hsla(0.6, 0.2, 0.1, 1.)));
    for row in 0..=(HEIGHT / ROW) as u32 + 1 {
        let y = row as f32 * ROW - scroll;
        let mut stripe = fill(bounds(24., y, WIDTH - 48., ROW), hsla(0.6, 0.2, 0.3, 0.3));
        stripe.corner_radii = Corners::all(ScaledPixels(24.));
        if row % 2 == 0 {
            scene.insert_primitive(stripe);
        }
        if row == 3 && lit {
            scene.insert_primitive(stripe);
        }
        for column in 0..36 {
            let glyph = AtlasKey::Glyph(RenderGlyphParams {
                font_id: FontId(0),
                glyph_id: GlyphId(column),
                font_size: px(14.),
                subpixel_variant: Point::default(),
                scale_factor: 3.,
                is_emoji: false,
                subpixel_rendering: false,
                dilation: 0,
            });
            let tile = atlas
                .get_or_insert_with(glyph, &mut || {
                    let ink = |at: u32| if at % 3 == 0 { 255 } else { at as u8 & 64 };
                    let extent = size(DevicePixels(24), DevicePixels(36));
                    Ok(Some((extent, Cow::Owned((0..24 * 36).map(ink).collect()))))
                })
                .expect("the tile fits")
                .expect("the tile is made");
            scene.insert_primitive(MonochromeSprite {
                order: 0,
                animation: SpriteAnimationId::default(),
                tile,
                bounds: bounds(200. + column as f32 * 30., y + 50., 24., 36.),
                content_mask,
                color: hsla(0., 0., 0.95, 1.),
                transformation: TransformationMatrix::unit(),
                edge_fade: [0.; 4],
            });
        }
    }
    scene.finish();
    scene
}

fn measure(name: &str, renderer: &mut dyn PlatformHeadlessRenderer, frames: u32) {
    let window = size(DevicePixels(WIDTH as i32), DevicePixels(HEIGHT as i32));
    for (what, step) in [("scrolling", 7.), ("one row", 0.)] {
        let mut times = Vec::new();
        let busy = processor_time();
        for frame in 0..frames {
            let scene = list(renderer, (frame as f32 * step) % ROW, frame % 2 == 0);
            let start = Instant::now();
            let drawn = if name == "cpu" {
                renderer.render_scene(&scene, window)
            } else {
                // Reading the image back is the only way to wait for the driver's threads.
                renderer.render_scene_to_image(&scene, window).map(drop)
            };
            drawn.expect("the frame is drawn");
            times.push(start.elapsed());
        }
        times.sort();
        println!(
            "{name}, {what}: {:.2?}, with {:.2} ms of processor time a frame",
            times[times.len() / 2],
            (processor_time() - busy) / frames as f64
        );
    }
}

/// Milliseconds of every thread so far, building the scenes included.
fn processor_time() -> f64 {
    let all = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let fields: Vec<_> = all.split(' ').collect();
    let ticks = |at: usize| fields.get(at).and_then(|ticks| ticks.parse::<f64>().ok());
    match (ticks(13), ticks(14)) {
        (Some(user), Some(system)) => (user + system) * 10.,
        _ => 0.,
    }
}

fn main() {
    measure("cpu", &mut CpuHeadlessRenderer::new(), 60);
    if std::env::args().nth(1).as_deref() == Some("cpu") {
        return;
    }
    match WgpuHeadlessRenderer::with_backend(HeadlessBackend::Software) {
        Ok(mut renderer) => measure("software Vulkan", &mut renderer, 12),
        Err(error) => println!("no software Vulkan: {error:#}"),
    }
}
