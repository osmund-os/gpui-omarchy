//! Writes a plan's pixels.
use crate::{
    atlas::Texels,
    color::Ink,
    damage::Rect,
    plan::{Item, Picture, Shape, Stencil},
    shape::{PathShape, QuadShape, distance},
};

/// Some rows of a frame.
pub(crate) struct Target<'a> {
    pub pixels: &'a mut [u32],
    /// Pixels from one row to the next.
    pub stride: usize,
    /// The row that `pixels` starts at.
    pub top: i32,
}

impl Target<'_> {
    #[inline]
    fn row(&mut self, y: i32, left: i32, right: i32) -> &mut [u32] {
        let start = (y - self.top) as usize * self.stride;
        &mut self.pixels[start + left as usize..start + right as usize]
    }

    fn each_row(&mut self, clip: &Rect, mut paint: impl FnMut(i32, &mut [u32])) {
        for y in clip.top..clip.bottom {
            paint(y, self.row(y, clip.left, clip.right));
        }
    }

    /// Asks for every pixel, by its center.
    fn shade(&mut self, clip: &Rect, ink: impl Fn(f32, f32) -> Ink) {
        self.each_row(clip, |y, row| shade(row, clip.left, y, &ink));
    }
}

fn shade(row: &mut [u32], left: i32, y: i32, ink: impl Fn(f32, f32) -> Ink) {
    for (pixel, x) in row.iter_mut().zip(left..) {
        *pixel = ink(x as f32 + 0.5, y as f32 + 0.5).over(*pixel);
    }
}

/// Paints everything in `area`, from the last item that hides all behind it.
pub(crate) fn paint(items: &[Item], target: &mut Target, area: &Rect) {
    let first = items.iter().rposition(|item| item.opaque.contains(area));
    if first.is_none() {
        target.each_row(area, |_, row| row.fill(0));
    }
    for item in &items[first.unwrap_or(0)..] {
        let clip = item.clip.intersect(area);
        if !clip.is_empty() {
            item.shape.paint(target, clip);
        }
    }
}

impl Shape {
    fn paint(&self, target: &mut Target, clip: Rect) {
        match self {
            Self::Fill(ink) => target.each_row(&clip, |_, row| ink.fill(row)),
            Self::Quad(shape) => quad(shape, target, &clip),
            Self::Shadow { shape, hidden } => {
                let hidden = hidden.intersect(&clip);
                let ink = |x, y| shape.at(x, y);
                if hidden.is_empty() {
                    return target.shade(&clip, ink);
                }
                let (bottom, top) = (hidden.top, hidden.bottom);
                target.shade(&Rect { bottom, ..clip }, ink);
                target.shade(&Rect { top, ..clip }, ink);
                let (right, left) = (hidden.left, hidden.right);
                target.shade(
                    &Rect {
                        right,
                        ..hidden.with_sides(&clip)
                    },
                    ink,
                );
                target.shade(
                    &Rect {
                        left,
                        ..hidden.with_sides(&clip)
                    },
                    ink,
                );
            }
            Self::Glyph {
                texels,
                ramp,
                left,
                top,
            } => target.each_row(&clip, |y, row| {
                let start = (y - top) as usize * texels.width + (clip.left - left) as usize;
                for (pixel, coverage) in row.iter_mut().zip(&texels.bytes[start..]) {
                    if *coverage != 0 {
                        *pixel = ramp[*coverage as usize].over(*pixel);
                    }
                }
            }),
            Self::Stencil(shape) => stencil(shape, target, &clip),
            Self::Picture(shape) => picture(shape, target, &clip),
            Self::Wave(shape) => target.shade(&clip, |x, y| shape.at(x, y)),
            Self::Path(shape) => path(shape, target, &clip),
        }
    }
}

impl Rect {
    /// These rows, as wide as `other`.
    fn with_sides(self, other: &Self) -> Self {
        Self {
            left: other.left,
            right: other.right,
            ..self
        }
    }
}

fn quad(shape: &QuadShape, target: &mut Target, clip: &Rect) {
    let (left, right) = (shape.area.x, shape.area.x + shape.area.width);
    let ink = |x, y| shape.at(x, y);
    target.each_row(clip, |y, row| {
        let Some(period) = shape.period() else {
            return shade(row, clip.left, y, ink);
        };
        let ends = shape.ends(y as f32 + 0.5);
        let start = ((left + ends.0).ceil() as i32).clamp(clip.left, clip.right);
        let end = ((right - ends.1).floor() as i32).clamp(start, clip.right);
        let (before, rest) = row.split_at_mut((start - clip.left) as usize);
        let (middle, after) = rest.split_at_mut((end - start) as usize);
        shade(before, clip.left, y, ink);
        shade(after, end, y, ink);
        if middle.is_empty() {
            return;
        }
        let at = |x: i32| shape.at(x as f32 + 0.5, y as f32 + 0.5);
        if period == 1 {
            return at(start).fill(middle);
        }
        let inks: [Ink; 4] = std::array::from_fn(|offset| at(start + offset as i32));
        for pixels in middle.chunks_mut(4) {
            for (pixel, ink) in pixels.iter_mut().zip(inks) {
                *pixel = ink.over(*pixel);
            }
        }
    });
}

/// Where a point lies between two texels: the first, the second and how far along, in 256ths.
#[inline]
fn between(at: f32, count: usize) -> (usize, usize, u32) {
    let at = ((at - 0.5).clamp(0., (count - 1) as f32) * 256. + 0.5) as usize;
    (
        at >> 8,
        (at >> 8).min(count - 1).saturating_add(1).min(count - 1),
        at as u32 & 255,
    )
}

fn stencil(shape: &Stencil, target: &mut Target, clip: &Rect) {
    let texels: &Texels = &shape.texels;
    let (width, height) = (texels.width as f32, texels.height as f32);
    let [[a, b, e], [c, d, f]] = shape.map;
    let [fade_left, fade_right, fade_in, fade_out] = shape.fade;
    let fades = fade_in > 0. || fade_out > 0.;
    target.shade(clip, |x, y| {
        let (u, v) = (a * x + b * y + e, c * x + d * y + f);
        if u < 0. || v < 0. || u >= width || v >= height {
            return shape.ramp[0];
        }
        let (left, right, along) = between(u, texels.width);
        let (above, below, down) = between(v, texels.height);
        let texel = |x: usize, y: usize| u32::from(texels.bytes[y * texels.width + x]);
        let upper = texel(left, above) * (256 - along) + texel(right, above) * along;
        let lower = texel(left, below) * (256 - along) + texel(right, below) * along;
        let coverage = (upper * (256 - down) + lower * down + 0x8000) >> 16;
        let ink = shape.ramp[coverage as usize];
        if !fades {
            return ink;
        }
        let mut shown = 1_f32;
        if fade_in > 0. {
            shown = ((x - fade_left) / fade_in).clamp(0., 1.);
        }
        if fade_out > 0. {
            shown = shown.min(((fade_right - x) / fade_out).clamp(0., 1.));
        }
        ink.scaled(shown)
    });
}

fn picture(shape: &Picture, target: &mut Target, clip: &Rect) {
    let texels: &Texels = &shape.texels;
    let (source, _) = texels.bytes.as_chunks::<4>();
    let area = &shape.area;
    let rounded = shape.radii != [0.; 4];
    let plain = !rounded && !shape.grayscale;
    let opacity = (shape.opacity.min(1.) * 256.).round() as u32;
    let widest = shape.radii.into_iter().fold(0., f32::max) + 1.;
    let paint = |pixel: &mut u32, mut color: u32, x: i32, y: i32| {
        if shape.grayscale {
            let [b, g, r, _] = color.to_le_bytes().map(f32::from);
            let gray = (0.2126 * r + 0.7152 * g + 0.0722 * b + 0.5) as u32;
            color = color & 0xff00_0000 | gray * 0x0001_0101;
        }
        let mut shown = opacity;
        if !plain {
            let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
            let inside = x - area.x > widest && area.x + area.width - x > widest
                || y - area.y > widest && area.y + area.height - y > widest;
            let edge = (x - area.x).min(area.x + area.width - x);
            let edge = edge.min(y - area.y).min(area.y + area.height - y);
            if !(inside && edge >= 0.5) {
                let coverage = (0.5 - distance(x, y, area, shape.radii)).clamp(0., 1.);
                shown = (coverage * opacity as f32).round() as u32;
            }
        }
        if shown == 256 && color >> 24 == 255 {
            *pixel = color;
        } else {
            *pixel = Ink::from_texel(color, shown).over(*pixel);
        }
    };

    let exact = (area.width, area.height) == (texels.width as f32, texels.height as f32)
        && area.x.fract() == 0.
        && area.y.fract() == 0.;
    if exact {
        let (left, top) = (area.x as i32, area.y as i32);
        return target.each_row(clip, |y, row| {
            let start = (y - top) as usize * texels.width + (clip.left - left) as usize;
            for ((pixel, texel), x) in row.iter_mut().zip(&source[start..]).zip(clip.left..) {
                paint(pixel, u32::from_le_bytes(*texel), x, y);
            }
        });
    }

    let (across, down) = (
        texels.width as f32 / area.width,
        texels.height as f32 / area.height,
    );
    let columns: Vec<_> = (clip.left..clip.right)
        .map(|x| between((x as f32 + 0.5 - area.x) * across, texels.width))
        .collect();
    target.each_row(clip, |y, row| {
        let (above, below, down) = between((y as f32 + 0.5 - area.y) * down, texels.height);
        let line = |y: usize| &source[y * texels.width..][..texels.width];
        let (above, below) = (line(above), line(below));
        for ((pixel, &(left, right, along)), x) in row.iter_mut().zip(&columns).zip(clip.left..) {
            let texel = |line: &[[u8; 4]], x: usize| u32::from_le_bytes(line[x]);
            let upper = mix(texel(above, left), texel(above, right), along);
            let lower = mix(texel(below, left), texel(below, right), along);
            paint(pixel, mix(upper, lower, down), x, y);
        }
    });
}

/// Every channel of two texels, `along` 256ths of the way from one to the other.
#[inline(always)]
fn mix(from: u32, to: u32, along: u32) -> u32 {
    const PAIR: u32 = 0x00ff_00ff;
    const HALF: u32 = 0x0080_0080;
    let back = 256 - along;
    let low = (from & PAIR) * back + (to & PAIR) * along + HALF;
    let high = (from >> 8 & PAIR) * back + (to >> 8 & PAIR) * along + HALF;
    low >> 8 & PAIR | high & !PAIR
}

fn path(shape: &PathShape, target: &mut Target, clip: &Rect) {
    let edge = |value: f32| (value - 0.5).ceil() as i32;
    for tile in &shape.tiles {
        let clip = clip.intersect(&Rect {
            left: edge(tile.top_left.x),
            top: edge(tile.top_left.y),
            right: edge(tile.bottom_right.x),
            bottom: edge(tile.bottom_right.y),
        });
        if !clip.is_empty() {
            target.shade(&clip, |x, y| shape.at(tile, x, y));
        }
    }
}
