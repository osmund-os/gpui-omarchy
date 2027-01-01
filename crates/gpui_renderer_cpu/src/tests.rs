//! Scenes drawn here and by a software Vulkan driver have to look the same.
use crate::CpuHeadlessRenderer;
use anyhow::{Context as _, Result};
use gpui::{
    AtlasKey, AtlasTile, Background, BorderStyle, Bounds, ColorSpace, ContentMask, Corners,
    DevicePixels, Edges, FontId, GlyphId, Hsla, ImageId, MonochromeSprite, PaintedPath, Pixels,
    PlatformAtlas, PlatformHeadlessRenderer, Point, PolychromeSprite, Quad, Radians,
    RenderGlyphParams, RenderImageParams, ScaledPixels, Scene, Shadow, Size, SpriteAnimationId,
    TransformationMatrix, Underline, checkerboard, hsla, linear_color_stop, linear_gradient,
    pattern_slash, point, px, size,
};
use gpui_renderer_wgpu::{HeadlessBackend, WgpuHeadlessRenderer};
use std::borrow::Cow;

const WIDTH: i32 = 240;
const HEIGHT: i32 = 160;

fn window() -> Size<DevicePixels> {
    size(DevicePixels(WIDTH), DevicePixels(HEIGHT))
}

fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<ScaledPixels> {
    Bounds {
        origin: point(ScaledPixels(x), ScaledPixels(y)),
        size: size(ScaledPixels(width), ScaledPixels(height)),
    }
}

fn everywhere() -> ContentMask<ScaledPixels> {
    ContentMask {
        bounds: bounds(0., 0., WIDTH as f32, HEIGHT as f32),
    }
}

fn corners(radius: f32) -> Corners<ScaledPixels> {
    Corners::all(ScaledPixels(radius))
}

fn quad(area: Bounds<ScaledPixels>, background: impl Into<Background>) -> Quad {
    Quad {
        bounds: area,
        content_mask: everywhere(),
        background: background.into(),
        ..Quad::default()
    }
}

fn backdrop(scene: &mut Scene, color: Hsla) {
    scene.insert_primitive(quad(everywhere().bounds, color));
}

/// A tile whose coverage runs through every value.
fn glyph(atlas: &dyn PlatformAtlas, id: u32, width: i32, height: i32) -> Result<AtlasTile> {
    let key = AtlasKey::Glyph(RenderGlyphParams {
        font_id: FontId(0),
        glyph_id: GlyphId(id),
        font_size: px(14.),
        subpixel_variant: Point::default(),
        scale_factor: 1.,
        is_emoji: false,
        subpixel_rendering: false,
        dilation: 0,
    });
    let size = size(DevicePixels(width), DevicePixels(height));
    let coverage = (0..width * height).map(|at| (at * 255 / (width * height - 1)) as u8);
    atlas
        .get_or_insert_with(key, &mut || {
            Ok(Some((size, Cow::Owned(coverage.clone().collect()))))
        })?
        .context("no tile")
}

fn photo(atlas: &dyn PlatformAtlas, id: usize, width: i32, height: i32) -> Result<AtlasTile> {
    let key = AtlasKey::Image(RenderImageParams {
        image_id: ImageId(id),
        frame_index: 0,
    });
    let size = size(DevicePixels(width), DevicePixels(height));
    let pixels = (0..height).flat_map(|y| {
        (0..width).flat_map(move |x| {
            let alpha = if x < width / 2 {
                255
            } else {
                255 - y * 200 / height
            };
            [x * 255 / width, y * 255 / height, 128, alpha].map(|value| value as u8)
        })
    });
    atlas
        .get_or_insert_with(key, &mut || {
            Ok(Some((size, Cow::Owned(pixels.clone().collect()))))
        })?
        .context("no tile")
}

fn letter(tile: AtlasTile, area: Bounds<ScaledPixels>, color: Hsla) -> MonochromeSprite {
    MonochromeSprite {
        order: 0,
        animation: SpriteAnimationId::default(),
        tile,
        bounds: area,
        content_mask: everywhere(),
        color,
        transformation: TransformationMatrix::unit(),
        edge_fade: [0.; 4],
    }
}

fn picture(tile: AtlasTile, area: Bounds<ScaledPixels>) -> PolychromeSprite {
    PolychromeSprite {
        order: 0,
        pad: 0,
        tile,
        grayscale: false.into(),
        opacity: 1.,
        bounds: area,
        content_mask: everywhere(),
        corner_radii: Corners::default(),
    }
}

fn shadow(area: Bounds<ScaledPixels>, blur: f32, radius: f32, inset: bool) -> Shadow {
    let reach = if inset { 0. } else { blur * 3. };
    Shadow {
        order: 0,
        blur_radius: ScaledPixels(blur),
        bounds: area.dilate(ScaledPixels(reach)),
        corner_radii: corners(radius),
        content_mask: everywhere(),
        color: hsla(0.6, 0.8, 0.2, 0.7),
        shape_bounds: area,
        shape_corner_radii: corners(radius),
        inset: inset.into(),
        pad: 0,
    }
}

type Build = dyn Fn(&mut Scene, &dyn PlatformAtlas) -> Result<()>;

fn scene(build: &Build, atlas: &dyn PlatformAtlas) -> Result<Scene> {
    let mut scene = Scene::default();
    build(&mut scene, atlas)?;
    scene.finish();
    Ok(scene)
}

/// No channel may be further off than `tolerance`.
#[track_caller]
fn looks_the_same(tolerance: u8, build: &Build) -> Result<()> {
    let mut ours = CpuHeadlessRenderer::new();
    let mut theirs = WgpuHeadlessRenderer::with_backend(HeadlessBackend::Software)?;
    let atlas = ours.sprite_atlas();
    let ours = ours.render_scene_to_image(&scene(build, &*atlas)?, window())?;
    let atlas = theirs.sprite_atlas();
    let theirs = theirs.render_scene_to_image(&scene(build, &*atlas)?, window())?;
    let mut worst = (0, 0);
    let mut wrong = 0;
    for (at, (ours, theirs)) in ours.pixels().iter().zip(theirs.pixels()).enumerate() {
        let off = ours.iter().zip(theirs).map(|(a, b)| a.abs_diff(*b)).max();
        let off = off.unwrap_or_default();
        wrong += usize::from(off > tolerance);
        worst = worst.max((off, at));
    }
    let (off, at) = worst;
    println!("off by at most {off}");
    assert!(
        off <= tolerance,
        "{wrong} pixels differ, by {off} at {}, {}: {:?}, not {:?}",
        at as i32 % WIDTH,
        at as i32 / WIDTH,
        ours.pixels()[at],
        theirs.pixels()[at],
    );
    Ok(())
}

#[test]
fn flat_and_translucent_rectangles() -> Result<()> {
    looks_the_same(1, &|scene, _| {
        backdrop(scene, hsla(0.3, 0.4, 0.2, 1.));
        for step in 0..8 {
            let at = step as f32;
            scene.insert_primitive(quad(
                bounds(3. + at * 23.3, 5. + at * 11.7, 60.5, 41.4),
                hsla(at / 8., 0.7, 0.5, 0.15 + at * 0.1),
            ));
        }
        let mut clipped = quad(bounds(100., 20., 90., 90.), hsla(0.1, 1., 0.5, 1.));
        clipped.content_mask.bounds = bounds(120.5, 30.4, 20.2, 33.9);
        scene.insert_primitive(clipped);
        Ok(())
    })
}

#[test]
fn corners_and_borders() -> Result<()> {
    looks_the_same(2, &|scene, _| {
        backdrop(scene, hsla(0., 0., 0.95, 1.));
        let styles = [BorderStyle::Solid, BorderStyle::Dashed];
        for (row, border_style) in styles.into_iter().enumerate() {
            for column in 0..4 {
                let mut shape = quad(
                    bounds(6.5 + column as f32 * 58., 8. + row as f32 * 76., 50., 62.),
                    hsla(0.55, 0.5, 0.5, if column == 2 { 0. } else { 0.8 }),
                );
                shape.border_style = border_style;
                shape.border_color = hsla(0.05, 0.9, 0.4, 0.75);
                shape.border_widths = Edges {
                    top: ScaledPixels(1. + column as f32),
                    right: ScaledPixels(2.),
                    bottom: ScaledPixels(if column == 1 { 0. } else { 2. }),
                    left: ScaledPixels(3.),
                };
                shape.corner_radii = Corners {
                    top_left: ScaledPixels(column as f32 * 7.),
                    top_right: ScaledPixels(column as f32 * 3.),
                    bottom_right: ScaledPixels(column as f32 * 5.),
                    bottom_left: ScaledPixels(0.),
                };
                scene.insert_primitive(shape);
            }
        }
        Ok(())
    })
}

#[test]
fn gradients_and_patterns() -> Result<()> {
    looks_the_same(2, &|scene, _| {
        backdrop(scene, hsla(0., 0., 0.1, 1.));
        let (from, to) = (hsla(0.9, 0.8, 0.5, 1.), hsla(0.5, 0.9, 0.4, 0.3));
        for (at, angle) in [0., 180., 90., 37.].into_iter().enumerate() {
            for (row, space) in [ColorSpace::Srgb, ColorSpace::Oklab]
                .into_iter()
                .enumerate()
            {
                let background = linear_gradient(
                    angle,
                    linear_color_stop(from, 0.1),
                    linear_color_stop(to, 0.9),
                )
                .color_space(space);
                let mut shape = quad(
                    bounds(4. + at as f32 * 58., 4. + row as f32 * 50., 50., 44.),
                    background,
                );
                shape.corner_radii = corners(row as f32 * 9.);
                scene.insert_primitive(shape);
            }
        }
        scene.insert_primitive(quad(
            bounds(4., 108., 100., 44.),
            pattern_slash(hsla(0.2, 1., 0.5, 1.), 3., 5.),
        ));
        scene.insert_primitive(quad(
            bounds(120., 108., 100., 44.),
            checkerboard(hsla(0.7, 1., 0.5, 0.5), 6.),
        ));
        Ok(())
    })
}

#[test]
fn shadows_under_and_inside() -> Result<()> {
    looks_the_same(2, &|scene, _| {
        backdrop(scene, hsla(0., 0., 1., 1.));
        scene.insert_primitive(shadow(bounds(30., 30., 60., 50.), 8., 10., false));
        let mut card = quad(bounds(28., 24., 60., 50.), hsla(0.5, 0.3, 0.9, 1.));
        card.corner_radii = corners(10.);
        scene.insert_primitive(card);
        scene.insert_primitive(shadow(bounds(130., 20., 80., 50.), 6., 12., true));
        scene.insert_primitive(shadow(bounds(130., 100., 70., 30.), 0., 8., false));
        Ok(())
    })
}

#[test]
fn text_and_icons() -> Result<()> {
    looks_the_same(3, &|scene, atlas| {
        backdrop(scene, hsla(0.6, 0.2, 0.15, 1.));
        scene.insert_primitive(quad(bounds(0., 80., 240., 80.), hsla(0., 0., 0.97, 1.)));
        let tile = glyph(atlas, 1, 17, 19)?;
        let colors = [
            hsla(0., 0., 1., 1.),
            hsla(0., 0., 0., 1.),
            hsla(0.3, 0.9, 0.4, 0.6),
        ];
        for (at, color) in colors.into_iter().enumerate() {
            for y in [10., 90.] {
                let x = 5. + at as f32 * 25.;
                scene.insert_primitive(letter(tile, bounds(x, y, 17., 19.), color));
            }
        }
        scene.insert_primitive(letter(tile, bounds(90.3, 9.6, 34., 30.), colors[0]));
        let mut turned = letter(tile, bounds(150., 20., 34., 38.), colors[0]);
        turned.transformation = TransformationMatrix::unit()
            .translate(point(ScaledPixels(167.), ScaledPixels(39.)))
            .rotate(Radians(0.6))
            .translate(point(ScaledPixels(-167.), ScaledPixels(-39.)));
        scene.insert_primitive(turned);
        let mut faded = letter(tile, bounds(90., 90., 17., 19.), colors[1]);
        faded.edge_fade = [92., 107., 5., 7.];
        scene.insert_primitive(faded);
        let mut wave = Underline {
            order: 0,
            wave_thickness: ScaledPixels(2.),
            bounds: bounds(120., 100., 90., 6.),
            content_mask: everywhere(),
            color: hsla(0., 1., 0.5, 1.),
            thickness: ScaledPixels(2.),
            wavy: true.into(),
        };
        scene.insert_primitive(wave);
        wave.wavy = false.into();
        wave.bounds = bounds(120., 120., 90., 2.);
        wave.color.a = 0.5;
        scene.insert_primitive(wave);
        Ok(())
    })
}

#[test]
fn pictures() -> Result<()> {
    looks_the_same(3, &|scene, atlas| {
        backdrop(scene, hsla(0.6, 0.2, 0.3, 1.));
        let tile = photo(atlas, 1, 40, 30)?;
        scene.insert_primitive(picture(tile, bounds(5., 5., 40., 30.)));
        scene.insert_primitive(picture(tile, bounds(60.4, 5.3, 71., 52.)));
        let mut rounded = picture(tile, bounds(5., 70., 80., 60.));
        rounded.corner_radii = corners(14.);
        scene.insert_primitive(rounded);
        let mut gray = picture(tile, bounds(100., 70., 33., 21.));
        gray.grayscale = true.into();
        gray.opacity = 0.6;
        scene.insert_primitive(gray);
        Ok(())
    })
}

#[test]
fn paths() -> Result<()> {
    looks_the_same(2, &|scene, _| {
        backdrop(scene, hsla(0.6, 0.2, 0.9, 1.));
        let mask = ContentMask {
            bounds: Bounds {
                origin: Point::default(),
                size: size(px(WIDTH as f32), px(HEIGHT as f32)),
            },
        };
        for (at, width) in [None, Some(3.)].into_iter().enumerate() {
            let x = |x: f32, y: f32| -> Point<Pixels> { point(px(x + at as f32 * 110.), px(y)) };
            let mut path = match width {
                None => gpui::PathBuilder::fill(),
                Some(width) => gpui::PathBuilder::stroke(px(width)),
            };
            path.move_to(x(10., 20.));
            path.curve_to(x(100., 60.), x(80., 0.));
            path.line_to(x(60.5, 140.));
            path.curve_to(x(10., 20.), x(0., 110.));
            path.close();
            scene.insert_primitive(PaintedPath::new(
                path.build()?,
                1.,
                mask,
                hsla(0.8, 0.7, 0.4, 0.8).into(),
            ));
        }
        Ok(())
    })
}

/// A list in a panel, scrolled, with a button that may be lit.
fn list(scene: &mut Scene, atlas: &dyn PlatformAtlas, scroll: f32, lit: bool) -> Result<()> {
    backdrop(scene, hsla(0.6, 0.2, 0.12, 1.));
    for row in 0..12 {
        let y = row as f32 * 20. - scroll;
        if row % 2 == 0 {
            let mut stripe = quad(bounds(44., y, 190., 20.), hsla(0.6, 0.2, 0.2, 0.5));
            stripe.corner_radii = corners(5.);
            scene.insert_primitive(stripe);
        }
        for column in 0..6 {
            let tile = glyph(atlas, row * 7 + column, 9, 12)?;
            let area = bounds(50. + column as f32 * 11., (y + 4.).floor(), 9., 12.);
            scene.insert_primitive(letter(tile, area, hsla(0., 0., 0.9, 1.)));
        }
    }
    let mut button = quad(
        bounds(6., 100., 30., 24.),
        hsla(0.3, 0.8, if lit { 0.6 } else { 0.3 }, 1.),
    );
    button.corner_radii = corners(6.);
    scene.insert_primitive(shadow(button.bounds, 2., 6., false));
    scene.insert_primitive(button);
    Ok(())
}

#[test]
fn a_changed_frame_repaints_no_more_than_it_must() -> Result<()> {
    let mut kept = CpuHeadlessRenderer::new();
    let atlas = kept.sprite_atlas();
    let steps = [
        (0., false),
        (0., true),
        (7., true),
        (7.5, false),
        (40., false),
        (0., false),
    ];
    for (scroll, lit) in steps {
        let build =
            move |scene: &mut Scene, atlas: &dyn PlatformAtlas| list(scene, atlas, scroll, lit);
        kept.draw(&scene(&build, &*atlas)?, window())?;
        let mut fresh = CpuHeadlessRenderer::new();
        let other = fresh.sprite_atlas();
        fresh.draw(&scene(&build, &*other)?, window())?;
        assert!(kept.pixels() == fresh.pixels(), "after {scroll} {lit}");

        let again = kept.draw(&scene(&build, &*atlas)?, window())?;
        assert!(again.is_empty(), "the same frame has no damage");
    }

    let build = |scene: &mut Scene, atlas: &dyn PlatformAtlas| list(scene, atlas, 0., true);
    let damage = kept.draw(&scene(&build, &*atlas)?, window())?;
    let rects = damage.rects();
    assert!(
        rects
            .iter()
            .all(|rect| rect.right <= 44 && rect.top >= 96 && rect.bottom <= 128),
        "a button lights up alone: {rects:?}"
    );
    Ok(())
}

#[test]
fn a_tile_in_a_freed_slot_is_not_the_one_before_it() -> Result<()> {
    let mut renderer = CpuHeadlessRenderer::new();
    let atlas = renderer.sprite_atlas();
    for id in 0..3 {
        let build = move |scene: &mut Scene, atlas: &dyn PlatformAtlas| {
            let tile = photo(atlas, id, 8, 8)?;
            scene.insert_primitive(picture(tile, bounds(0., 0., 8., 8.)));
            Ok(())
        };
        let damage = renderer.draw(&scene(&build, &*atlas)?, window())?;
        assert!(!damage.is_empty());
        atlas.remove(&AtlasKey::Image(RenderImageParams {
            image_id: ImageId(id),
            frame_index: 0,
        }));
    }
    Ok(())
}
