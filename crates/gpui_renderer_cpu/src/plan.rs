//! A scene as a list of things to paint, back to front, each with the pixels it can touch.
use crate::{
    CpuAtlas,
    atlas::Texels,
    color::{Color, Ink, TextTuning},
    damage::{Mark, Rect},
    shape::{Area, PathShape, QuadShape, ShadowShape, WaveShape, radii},
};
use gpui::{
    AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, ContentMask, Hsla, MonochromeSprite,
    PaintedPath, PolychromeSprite, PrimitiveBatch, Quad, ScaledPixels, Scene, Shadow,
    SpriteAnimationId, TileId, TransformationMatrix, Underline,
};
use gpui_util::collections::{FxHashMap, FxHasher};
use std::{hash::Hasher, sync::Arc};

/// How many text colors stay worked out between frames.
const MAX_RAMPS: usize = 64;

/// How many items after a shadow may turn out to hide its middle.
const SHADOW_COVER_SEARCH: usize = 8;

pub(crate) type Ramp = Arc<[Ink; 256]>;

pub(crate) struct Item {
    pub clip: Rect,
    /// Where nothing behind it shows.
    pub opaque: Rect,
    pub shape: Shape,
}

pub(crate) enum Shape {
    Fill(Ink),
    Quad(Box<QuadShape>),
    Shadow {
        shape: Box<ShadowShape>,
        /// What a later item paints over whatever the shadow does.
        hidden: Rect,
    },
    /// Coverage, pixel for pixel.
    Glyph {
        texels: Arc<Texels>,
        ramp: Ramp,
        left: i32,
        top: i32,
    },
    Stencil(Box<Stencil>),
    Picture(Box<Picture>),
    Wave(Box<WaveShape>),
    Path(Box<PathShape>),
}

/// Coverage that is scaled, turned or faded.
pub(crate) struct Stencil {
    pub texels: Arc<Texels>,
    pub ramp: Ramp,
    /// From a pixel's center to texels: each row is `x`, `y` and the offset.
    pub map: [[f32; 3]; 2],
    pub fade: [f32; 4],
}

pub(crate) struct Picture {
    pub texels: Arc<Texels>,
    pub area: Area,
    pub radii: [f32; 4],
    pub grayscale: bool,
    pub opacity: f32,
}

#[derive(Default)]
pub(crate) struct Plan {
    pub items: Vec<Item>,
    pub marks: Vec<Mark>,
    ramps: FxHashMap<[u32; 4], Ramp>,
}

/// The pixels whose centers are inside both areas.
fn cover(bounds: Bounds<ScaledPixels>, mask: &ContentMask<ScaledPixels>, window: &Rect) -> Rect {
    let mask = mask.bounds;
    let edge = |value: f32| (value - 0.5).ceil() as i32;
    Rect {
        left: edge(bounds.left().0.max(mask.left().0)),
        top: edge(bounds.top().0.max(mask.top().0)),
        right: edge(bounds.right().0.min(mask.right().0)),
        bottom: edge(bounds.bottom().0.min(mask.bottom().0)),
    }
    .intersect(window)
}

fn look<T: Copy>(kind: u8, primitive: &T, also: u64) -> u64 {
    // SAFETY: primitives are `repr(C)` without padding, as the GPU is sent them byte for byte.
    let bytes =
        unsafe { std::slice::from_raw_parts((primitive as *const T).cast::<u8>(), size_of::<T>()) };
    let mut hasher = FxHasher::default();
    hasher.write_u8(kind);
    hasher.write_u64(also);
    hasher.write(bytes);
    hasher.finish()
}

/// A tile's look is its texels', wherever the atlas keeps them.
fn no_tile(kind: AtlasTextureKind) -> AtlasTile {
    AtlasTile {
        texture_id: AtlasTextureId { index: 0, kind },
        tile_id: TileId(0),
        padding: 0,
        bounds: Bounds::default(),
    }
}

impl Plan {
    pub fn build(
        &mut self,
        scene: &Scene,
        atlas: &CpuAtlas,
        tuning: &TextTuning,
        width: i32,
        height: i32,
    ) {
        self.items.clear();
        self.marks.clear();
        if self.ramps.len() > MAX_RAMPS {
            self.ramps.clear();
        }
        let window = Rect {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        for batch in scene.batches() {
            match batch {
                PrimitiveBatch::Shadows(range) => scene.shadows[range]
                    .iter()
                    .for_each(|shadow| self.shadow(shadow, &window)),
                PrimitiveBatch::Quads(range) => scene.quads[range]
                    .iter()
                    .for_each(|quad| self.quad(quad, &window)),
                PrimitiveBatch::Paths(range) => scene.paths[range]
                    .iter()
                    .for_each(|path| self.path(path, &window)),
                PrimitiveBatch::Underlines(range) => scene.underlines[range]
                    .iter()
                    .for_each(|underline| self.underline(underline, &window)),
                PrimitiveBatch::MonochromeSprites { range, .. } => {
                    for sprite in &scene.monochrome_sprites[range] {
                        self.stencil(sprite, atlas, tuning, &window);
                    }
                }
                PrimitiveBatch::PolychromeSprites { range, .. } => {
                    for sprite in &scene.polychrome_sprites[range] {
                        self.picture(sprite, atlas, &window);
                    }
                }
                // The renderer says it has no subpixel text, and the rest needs a GPU.
                PrimitiveBatch::SubpixelSprites { .. }
                | PrimitiveBatch::Surfaces(_)
                | PrimitiveBatch::NativeViews(_)
                | PrimitiveBatch::BackdropBlurs(_) => {}
            }
        }
        self.hide_shadows();
    }

    /// Keeps the marks, which the next frame is compared with.
    pub fn trim(&mut self) {
        self.items = Vec::new();
        self.ramps = FxHashMap::default();
        self.marks.shrink_to_fit();
    }

    fn push(&mut self, clip: Rect, opaque: Rect, look: u64, shape: Shape) {
        self.items.push(Item {
            clip,
            opaque,
            shape,
        });
        self.marks.push(Mark { look, clip });
    }

    fn fill(&mut self, clip: Rect, ink: Ink) {
        if !ink.is_clear() {
            let opaque = if ink.is_opaque() {
                clip
            } else {
                Rect::default()
            };
            // Where it is says all there is about its shape.
            let look = look(0, &ink, 0);
            self.push(clip, opaque, look, Shape::Fill(ink));
        }
    }

    fn quad(&mut self, quad: &Quad, window: &Rect) {
        let clip = cover(quad.bounds, &quad.content_mask, window);
        if clip.is_empty() {
            return;
        }
        let shape = QuadShape::from(quad);
        if shape.is_clear() {
            return;
        }
        let solid = match shape.fill {
            crate::shape::Fill::Solid(color) => Some(color),
            _ => None,
        };
        if let Some(color) = solid
            && shape.is_plain()
        {
            return self.fill(clip, Ink::new(color, 1.));
        }
        let mut opaque = Rect::default();
        if solid.is_some_and(|color| Ink::new(color, 1.).is_opaque()) {
            let (left, top, right, bottom) = shape.inside();
            let area = &shape.area;
            opaque = clip.intersect(&Rect {
                left: (area.x + left).ceil() as i32,
                top: (area.y + top).ceil() as i32,
                right: (area.x + area.width - right).floor() as i32,
                bottom: (area.y + area.height - bottom).floor() as i32,
            });
        }
        let look = look(
            1,
            &Quad {
                order: 0,
                content_mask: ContentMask::default(),
                ..*quad
            },
            0,
        );
        self.push(clip, opaque, look, Shape::Quad(Box::new(shape)));
    }

    fn shadow(&mut self, shadow: &Shadow, window: &Rect) {
        let clip = cover(shadow.bounds, &shadow.content_mask, window);
        if clip.is_empty() || shadow.color.a <= 0. {
            return;
        }
        let look = look(
            2,
            &Shadow {
                order: 0,
                content_mask: ContentMask::default(),
                ..*shadow
            },
            0,
        );
        let shape = Shape::Shadow {
            shape: Box::new(shadow.into()),
            hidden: Rect::default(),
        };
        self.push(clip, Rect::default(), look, shape);
    }

    /// A shadow mostly lies under what casts it, and costs more a pixel than anything else.
    fn hide_shadows(&mut self) {
        for at in 0..self.items.len() {
            let (shadow, later) = self.items[at..].split_first_mut().unwrap();
            if let Shape::Shadow { hidden, .. } = &mut shadow.shape {
                let area = |rect: &Rect| {
                    i64::from(rect.right - rect.left) * i64::from(rect.bottom - rect.top)
                };
                *hidden = later
                    .iter()
                    .take(SHADOW_COVER_SEARCH)
                    .map(|item| item.opaque.intersect(&shadow.clip))
                    .filter(|rect| !rect.is_empty())
                    .max_by_key(area)
                    .unwrap_or_default();
            }
        }
    }

    fn underline(&mut self, underline: &Underline, window: &Rect) {
        let clip = cover(underline.bounds, &underline.content_mask, window);
        if clip.is_empty() || underline.color.a <= 0. {
            return;
        }
        if !underline.wavy.as_bool() {
            let color = Color::from(underline.color);
            return self.fill(clip, Ink::new(color, color.a));
        }
        let look = look(
            3,
            &Underline {
                order: 0,
                content_mask: ContentMask::default(),
                ..*underline
            },
            0,
        );
        let shape = Shape::Wave(Box::new(underline.into()));
        self.push(clip, Rect::default(), look, shape);
    }

    fn ramp(&mut self, color: Hsla, tuning: &TextTuning) -> Ramp {
        let key = [color.h, color.s, color.l, color.a].map(f32::to_bits);
        self.ramps
            .entry(key)
            .or_insert_with(|| tuning.ramp(color.into()).into())
            .clone()
    }

    fn stencil(
        &mut self,
        sprite: &MonochromeSprite,
        atlas: &CpuAtlas,
        tuning: &TextTuning,
        window: &Rect,
    ) {
        if sprite.color.a <= 0. {
            return;
        }
        let Some(texels) = atlas.texels(&sprite.tile) else {
            return;
        };
        if texels.width == 0 || texels.height == 0 {
            return;
        }
        let [[a, b], [c, d]] = sprite.transformation.rotation_scale;
        let [dx, dy] = sprite.transformation.translation;
        let (x, y) = (sprite.bounds.origin.x.0, sprite.bounds.origin.y.0);
        let (width, height) = (sprite.bounds.size.width.0, sprite.bounds.size.height.0);
        let corners = [
            (x, y),
            (x + width, y),
            (x, y + height),
            (x + width, y + height),
        ]
        .map(|(x, y)| (a * x + b * y + dx, c * x + d * y + dy));
        let (first_x, first_y) = corners[0];
        let (mut low, mut high) = ((first_x, first_y), (first_x, first_y));
        for (x, y) in corners {
            low = (low.0.min(x), low.1.min(y));
            high = (high.0.max(x), high.1.max(y));
        }
        let reach = Bounds::from_corners(
            gpui::point(ScaledPixels(low.0), ScaledPixels(low.1)),
            gpui::point(ScaledPixels(high.0), ScaledPixels(high.1)),
        );
        let clip = cover(reach, &sprite.content_mask, window);
        let determinant = a * d - b * c;
        if clip.is_empty() || determinant == 0. || !determinant.is_finite() {
            return;
        }
        let ramp = self.ramp(sprite.color, tuning);
        let fades = sprite.edge_fade[2] > 0. || sprite.edge_fade[3] > 0.;
        let look = look(
            4,
            &MonochromeSprite {
                order: 0,
                animation: SpriteAnimationId::default(),
                tile: no_tile(AtlasTextureKind::Monochrome),
                content_mask: ContentMask::default(),
                edge_fade: if fades { sprite.edge_fade } else { [0.; 4] },
                ..*sprite
            },
            texels.serial,
        );
        let shape = if !fades
            && sprite.transformation == TransformationMatrix::unit()
            && (width, height) == (texels.width as f32, texels.height as f32)
            && x.fract() == 0.
            && y.fract() == 0.
        {
            Shape::Glyph {
                texels,
                ramp,
                left: x as i32,
                top: y as i32,
            }
        } else {
            let (across, down) = (texels.width as f32 / width, texels.height as f32 / height);
            let (a, b, c, d) = (
                d / determinant,
                -b / determinant,
                -c / determinant,
                a / determinant,
            );
            Shape::Stencil(Box::new(Stencil {
                texels,
                ramp,
                map: [
                    [a * across, b * across, (-a * dx - b * dy - x) * across],
                    [c * down, d * down, (-c * dx - d * dy - y) * down],
                ],
                fade: sprite.edge_fade,
            }))
        };
        self.push(clip, Rect::default(), look, shape);
    }

    fn picture(&mut self, sprite: &PolychromeSprite, atlas: &CpuAtlas, window: &Rect) {
        let clip = cover(sprite.bounds, &sprite.content_mask, window);
        if clip.is_empty() || sprite.opacity <= 0. {
            return;
        }
        let Some(texels) = atlas.texels(&sprite.tile) else {
            return;
        };
        if texels.width == 0 || texels.height == 0 {
            return;
        }
        let look = look(
            5,
            &PolychromeSprite {
                order: 0,
                tile: no_tile(AtlasTextureKind::Polychrome),
                content_mask: ContentMask::default(),
                ..*sprite
            },
            texels.serial,
        );
        let shape = Shape::Picture(Box::new(Picture {
            texels,
            area: sprite.bounds.into(),
            radii: radii(sprite.corner_radii),
            grayscale: sprite.grayscale.as_bool(),
            opacity: sprite.opacity,
        }));
        self.push(clip, Rect::default(), look, shape);
    }

    fn path(&mut self, path: &PaintedPath, window: &Rect) {
        let (mut paints, mut curves, mut tiles) = (Vec::new(), Vec::new(), Vec::new());
        path.append_to(&mut paints, &mut curves, &mut tiles);
        let Some(paint) = paints.first() else {
            return;
        };
        let mut hasher = FxHasher::default();
        let mut reach: Option<Bounds<ScaledPixels>> = None;
        for tile in &tiles {
            hasher.write_u64(look(6, tile, 0));
            let bounds = Bounds::from_corners(
                tile.top_left.map(ScaledPixels),
                tile.bottom_right.map(ScaledPixels),
            );
            reach = Some(reach.map_or(bounds, |reach| reach.union(&bounds)));
        }
        let Some(reach) = reach else {
            return;
        };
        let clip = cover(reach, &paint.content_mask, window);
        if clip.is_empty() {
            return;
        }
        for curve in &curves {
            hasher.write_u64(look(7, curve, 0));
        }
        let look = look(
            8,
            &gpui::PathPaint {
                content_mask: ContentMask::default(),
                ..*paint
            },
            hasher.finish(),
        );
        let shape = Shape::Path(Box::new(PathShape::new(paint, tiles, curves)));
        self.push(clip, Rect::default(), look, shape);
    }
}
