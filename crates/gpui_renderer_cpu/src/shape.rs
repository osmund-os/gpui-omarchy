//! What each pixel of a shape is, worked out as the shaders in `gpui_renderer_wgpu` do it.
use crate::color::{Color, Ink};
use gpui::{
    Background, BackgroundPaint, BorderStyle, Bounds, ColorSpace, Corners, PathCurve, PathPaint,
    PathTile, Quad, ScaledPixels, Shadow, Underline,
};
use std::f32::consts::{FRAC_2_SQRT_PI, FRAC_PI_2, PI, SQRT_2};

fn saturate(value: f32) -> f32 {
    value.clamp(0., 1.)
}

/// An area in device pixels.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Area {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl From<Bounds<ScaledPixels>> for Area {
    fn from(bounds: Bounds<ScaledPixels>) -> Self {
        Self {
            x: bounds.origin.x.0,
            y: bounds.origin.y.0,
            width: bounds.size.width.0,
            height: bounds.size.height.0,
        }
    }
}

/// Top left, top right, bottom right, bottom left.
pub(crate) fn radii(corners: Corners<ScaledPixels>) -> [f32; 4] {
    [
        corners.top_left.0,
        corners.top_right.0,
        corners.bottom_right.0,
        corners.bottom_left.0,
    ]
}

fn pick(x: f32, y: f32, [top_left, top_right, bottom_right, bottom_left]: [f32; 4]) -> f32 {
    match (x < 0., y < 0.) {
        (true, true) => top_left,
        (true, false) => bottom_left,
        (false, true) => top_right,
        (false, false) => bottom_right,
    }
}

fn corner_distance(x: f32, y: f32, radius: f32) -> f32 {
    if radius == 0. {
        x.max(y)
    } else {
        let (outside_x, outside_y) = (x.max(0.), y.max(0.));
        (outside_x * outside_x + outside_y * outside_y).sqrt() + x.max(y).min(0.) - radius
    }
}

/// How far a point is outside a rounded rectangle; negative inside it.
pub(crate) fn distance(x: f32, y: f32, area: &Area, radii: [f32; 4]) -> f32 {
    let (half_width, half_height) = (area.width / 2., area.height / 2.);
    let (x, y) = (x - area.x - half_width, y - area.y - half_height);
    let radius = pick(x, y, radii);
    corner_distance(
        x.abs() - half_width + radius,
        y.abs() - half_height + radius,
        radius,
    )
}

/// An ordered threshold between -1 and 1, so a slow gradient doesn't show bands.
fn dither(x: f32, y: f32) -> f32 {
    let (x, y) = (x as u32 & 3, y as u32 & 3);
    let z = x ^ y;
    let threshold = (z & 1) << 3 | (y & 1) << 2 | (z & 2) | (y & 2) >> 1;
    (threshold as f32 + 0.5) / 8. - 1.
}

fn to_linear(value: f32) -> f32 {
    if value < 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(value: f32) -> f32 {
    if value < 0.0031308 {
        value * 12.92
    } else {
        1.055 * value.powf(1. / 2.4) - 0.055
    }
}

/// <https://bottosson.github.io/posts/oklab/>
fn to_oklab(color: Color) -> Color {
    let (r, g, b) = (to_linear(color.r), to_linear(color.g), to_linear(color.b));
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    Color {
        r: 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        g: 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        b: 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        a: color.a,
    }
}

fn from_oklab(color: Color) -> Color {
    let l = (color.r + 0.396_337_78 * color.g + 0.215_803_76 * color.b).powi(3);
    let m = (color.r - 0.105_561_346 * color.g - 0.063_854_17 * color.b).powi(3);
    let s = (color.r - 0.089_484_18 * color.g - 1.291_485_5 * color.b).powi(3);
    Color {
        r: from_linear(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s),
        g: from_linear(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s),
        b: from_linear(-0.004_196_086 * l - 0.703_418_6 * m + 1.707_614_7 * s),
        a: color.a,
    }
}

/// The unit vector of a CSS gradient angle. Exact along the axes, where noise would split a line.
fn gradient_direction(degrees: f32) -> (f32, f32) {
    let turn = degrees % 360.;
    if turn == 0. {
        (0., -1.)
    } else if turn == 90. || turn == -270. {
        (1., 0.)
    } else if turn.abs() == 180. {
        (0., 1.)
    } else if turn == 270. || turn == -90. {
        (-1., 0.)
    } else {
        let (sin, cos) = (turn - 90.).to_radians().sin_cos();
        (cos, sin)
    }
}

/// A background, ready to ask for the color at a point.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Fill {
    Solid(Color),
    Gradient {
        direction: (f32, f32),
        start: f32,
        end: f32,
        from: Color,
        to: Color,
        oklab: bool,
    },
    Slash {
        color: Color,
        period: f32,
        threshold: f32,
    },
    Checkerboard {
        color: Color,
        cell: f32,
    },
}

impl From<&Background> for Fill {
    fn from(background: &Background) -> Self {
        match background.paint() {
            BackgroundPaint::Solid(color) => Self::Solid(color.into()),
            BackgroundPaint::LinearGradient {
                angle,
                color_space,
                stops: [from, to],
            } => {
                let oklab = color_space == ColorSpace::Oklab;
                let end = |color: Color| if oklab { to_oklab(color) } else { color };
                Self::Gradient {
                    direction: gradient_direction(angle),
                    start: from.percentage,
                    end: to.percentage,
                    from: end(from.color.into()),
                    to: end(to.color.into()),
                    oklab,
                }
            }
            BackgroundPaint::PatternSlash { color, packed } => {
                let width = packed / 65535. / 255.;
                // As shaders take a remainder. The exact one puts far stripes elsewhere.
                let interval = packed - 65535. * (packed / 65535.).trunc();
                let height = width + interval / 255.;
                let period = height * (PI / 4.).sin();
                Self::Slash {
                    color: color.into(),
                    period,
                    threshold: period * (width / height) / 2.,
                }
            }
            BackgroundPaint::Checkerboard { color, size } => Self::Checkerboard {
                color: color.into(),
                cell: size,
            },
        }
    }
}

impl Fill {
    /// After how many pixels a row repeats itself, if it does.
    pub fn period(&self) -> Option<usize> {
        match self {
            Self::Solid(_) => Some(1),
            // Only the dither changes along the row.
            Self::Gradient { direction, .. } if direction.0 == 0. => Some(4),
            _ => None,
        }
    }

    pub fn at(&self, x: f32, y: f32, area: &Area) -> Color {
        match *self {
            Self::Solid(color) => color,
            Self::Gradient {
                direction,
                start,
                end,
                from,
                to,
                oklab,
            } => {
                let extent = direction.0.abs() * area.width + direction.1.abs() * area.height;
                let mut t = 0.;
                if extent > 0. {
                    let along = (x - area.x - area.width * 0.5) * direction.0
                        + (y - area.y - area.height * 0.5) * direction.1;
                    let progress = 0.5 + along / extent;
                    t = if end > start {
                        saturate((progress - start) / (end - start))
                    } else if progress >= start {
                        1.
                    } else {
                        0.
                    };
                }
                let mix = |from: f32, to: f32| from + (to - from) * t;
                let mut color = Color {
                    r: mix(from.r, to.r),
                    g: mix(from.g, to.g),
                    b: mix(from.b, to.b),
                    a: mix(from.a, to.a),
                };
                if oklab {
                    color = from_oklab(color);
                }
                let dither = dither(x, y) / 255.;
                Color {
                    r: color.r + dither,
                    g: color.g + dither,
                    b: color.b + dither,
                    a: color.a + dither * 1.5,
                }
            }
            Self::Slash {
                color,
                period,
                threshold,
            } => {
                let (sin, cos) = (PI / 4.).sin_cos();
                let pattern = ((x - area.x) * cos + (y - area.y) * sin) % period;
                let distance = pattern.min(period - pattern) - threshold;
                color.with_alpha(color.a * saturate(0.5 - distance))
            }
            Self::Checkerboard { color, cell } => {
                let index = ((x - area.x) / cell).floor() + ((y - area.y) / cell).floor();
                color.with_alpha(color.a * saturate(index % 2.))
            }
        }
    }
}

/// A rectangle with corners, a border or a background of more than one color.
#[derive(Debug)]
pub(crate) struct QuadShape {
    pub area: Area,
    pub fill: Fill,
    radii: [f32; 4],
    /// Top, right, bottom, left.
    widths: [f32; 4],
    border: Color,
    dashed: bool,
    shaped: bool,
}

impl From<&Quad> for QuadShape {
    fn from(quad: &Quad) -> Self {
        let radii = radii(quad.corner_radii);
        let widths = [
            quad.border_widths.top.0,
            quad.border_widths.right.0,
            quad.border_widths.bottom.0,
            quad.border_widths.left.0,
        ];
        Self {
            area: quad.bounds.into(),
            fill: (&quad.background).into(),
            radii,
            widths,
            border: quad.border_color.into(),
            dashed: quad.border_style == BorderStyle::Dashed,
            shaped: radii.iter().chain(&widths).any(|value| *value != 0.),
        }
    }
}

impl QuadShape {
    pub fn is_plain(&self) -> bool {
        !self.shaped
    }

    pub fn is_clear(&self) -> bool {
        let no_border = self.border.a <= 0. || self.widths.iter().all(|width| *width == 0.);
        no_border && matches!(self.fill, Fill::Solid(color) if color.a <= 0.)
    }

    /// After how many pixels a row repeats itself between its two ends, if it does.
    pub fn period(&self) -> Option<usize> {
        if self.dashed {
            None
        } else {
            self.fill.period()
        }
    }

    /// How far from the left and the right edge the row at `y` is more than its background and the
    /// borders above and below.
    pub fn ends(&self, y: f32) -> (f32, f32) {
        if !self.shaped {
            return (0., 0.);
        }
        let [top_left, top_right, bottom_right, bottom_left] = self.radii;
        let (from_top, from_bottom) = (y - self.area.y, self.area.y + self.area.height - y);
        let end = |above: f32, below: f32, width: f32| {
            let mut end = width;
            if from_top <= above + 1. {
                end = end.max(above);
            }
            if from_bottom <= below + 1. {
                end = end.max(below);
            }
            end + 1.
        };
        (
            end(top_left, bottom_left, self.widths[3]),
            end(top_right, bottom_right, self.widths[1]),
        )
    }

    /// The part that is background alone.
    pub fn inside(&self) -> (f32, f32, f32, f32) {
        if !self.shaped {
            return (0., 0., 0., 0.);
        }
        let [top, right, bottom, left] = self.widths;
        let [top_left, top_right, bottom_right, bottom_left] = self.radii;
        (
            left + 1.,
            top.max(top_left).max(top_right) + 1.,
            right + 1.,
            bottom.max(bottom_left).max(bottom_right) + 1.,
        )
    }

    pub fn at(&self, x: f32, y: f32) -> Ink {
        let background = self.fill.at(x, y, &self.area);
        if !self.shaped {
            return Ink::new(background, 1.);
        }
        let (half_width, half_height) = (self.area.width / 2., self.area.height / 2.);
        let point = (x - self.area.x, y - self.area.y);
        let from_center = (point.0 - half_width, point.1 - half_height);
        let radius = pick(from_center.0, from_center.1, self.radii);
        let [top, right, bottom, left] = self.widths;
        let reduced = |width: f32| if width == 0. { -0.5 } else { width };
        let border = (
            reduced(if from_center.0 < 0. { left } else { right }),
            reduced(if from_center.1 < 0. { top } else { bottom }),
        );
        let to_corner = (
            from_center.0.abs() - half_width,
            from_center.1.abs() - half_height,
        );
        let to_arc = (to_corner.0 + radius, to_corner.1 + radius);
        let near_arc = to_arc.0 >= 0. && to_arc.1 >= 0.;
        let straight = (to_corner.0 + border.0, to_corner.1 + border.1);
        if straight.0 < -0.5 && straight.1 < -0.5 && !near_arc {
            return Ink::new(background, 1.);
        }

        let outer = corner_distance(to_arc.0, to_arc.1, radius);
        let inner = if to_arc.0 <= 0. || to_arc.1 <= 0. {
            -straight.0.max(straight.1)
        } else if straight.0 > 0. || straight.1 > 0. {
            -1.
        } else if border.0 == border.1 {
            -(outer + border.0)
        } else {
            let ellipse = ((radius - border.0).max(0.), (radius - border.1).max(0.));
            let (x, y) = (to_arc.0 / ellipse.0, to_arc.1 / ellipse.1);
            ((x * x + y * y).sqrt() - 1.) * (ellipse.0 + ellipse.1) * -0.5
        };

        let mut color = background;
        if inner.max(outer) < 0.5 {
            let mut alpha = self.border.a * saturate(0.5 - inner);
            if self.dashed {
                alpha *= self.dash(point, from_center, to_arc, radius);
            }
            color = background.under(self.border.with_alpha(alpha));
        }
        Ink::new(color, saturate(0.5 - outer))
    }

    /// How much of the border a dash covers here. Dashes are two widths long and a width apart.
    fn dash(
        &self,
        point: (f32, f32),
        from_center: (f32, f32),
        to_arc: (f32, f32),
        radius: f32,
    ) -> f32 {
        const LENGTH: f32 = 2. / 3.;
        let [top, right, bottom, left] = self.widths;
        let (width, height) = (self.area.width, self.area.height);
        let horizontal = to_arc.0 < to_arc.1;
        let unrounded = self.radii == [0.; 4];
        let (t, mut whole, velocity);
        if unrounded {
            let (along, side, border) = if horizontal {
                (point.0, width, top.max(bottom))
            } else {
                (point.1, height, left.max(right))
            };
            velocity = 1. / 3. / border;
            t = along * velocity;
            whole = side * velocity - LENGTH;
        } else {
            let [top_left, top_right, bottom_right, bottom_left] = self.radii;
            let speed = |width: f32| if width <= 0. { 0. } else { 1. / 3. / width };
            let [on_top, on_right, on_bottom, on_left] = self.widths.map(speed);
            let corner = |a: f32, b: f32| {
                if a == 0. {
                    b
                } else if b == 0. {
                    a
                } else {
                    a.min(b)
                }
            };
            let speeds = [
                corner(on_top, on_left),
                corner(on_top, on_right),
                corner(on_bottom, on_right),
                corner(on_bottom, on_left),
            ];
            let arc = |at: usize| self.radii[at] * FRAC_PI_2 * speeds[at];
            // Clockwise from the top left corner's end.
            let to_top_right = (width - top_left - top_right) * on_top;
            let to_right = to_top_right + arc(1);
            let to_bottom_right = to_right + (height - top_right - bottom_right) * on_right;
            let to_bottom = to_bottom_right + arc(2);
            let to_bottom_left = to_bottom + (width - bottom_right - bottom_left) * on_bottom;
            let to_left = to_bottom_left + arc(3);
            let to_top_left = to_left + (height - bottom_left - top_left) * on_left;
            whole = to_top_left + arc(0);
            let is_left = from_center.0 < 0.;
            let is_top = from_center.1 < 0.;
            if to_arc.0 >= 0. && to_arc.1 >= 0. {
                let along = to_arc.1.atan2(to_arc.0) * radius;
                velocity = pick(from_center.0, from_center.1, speeds);
                t = match (is_left, is_top) {
                    (false, true) => to_right - along * velocity,
                    (false, false) => to_bottom_right + along * velocity,
                    (true, false) => to_left - along * velocity,
                    (true, true) => to_top_left + along * velocity,
                };
            } else if horizontal {
                velocity = if is_top { on_top } else { on_bottom };
                t = if is_top {
                    (point.0 - top_left) * velocity
                } else {
                    to_bottom_left - (point.0 - bottom_left) * velocity
                };
            } else {
                velocity = if is_left { on_left } else { on_right };
                t = if is_left {
                    to_top_left - (point.1 - top_left) * velocity
                } else {
                    to_right + (point.1 - top_right) * velocity
                };
            }
        }

        let period = if whole >= 1. {
            whole / whole.floor()
        } else if unrounded && whole > LENGTH {
            whole
        } else {
            return 1.;
        };
        whole = (t + period / 2. - LENGTH / 2.) % period - period / 2.;
        saturate(0.5 - (whole.abs() - LENGTH / 2.) / velocity)
    }
}

fn erf7(value: f32) -> f32 {
    let x = value.clamp(-10., 10.) * FRAC_2_SQRT_PI;
    let xx = x * x;
    let y = x + (0.24295 + (0.03395 + 0.0104 * xx) * xx) * (x * xx);
    y / (1. + y * y).sqrt()
}

/// A rounded rectangle, blurred. Raph Levien's approximation:
/// <https://raphlinus.github.io/graphics/2020/04/21/blurred-rounded-rects.html>
#[derive(Debug)]
pub(crate) struct ShadowShape {
    color: Color,
    area: Area,
    radii: [f32; 4],
    shape: Area,
    shape_radii: [f32; 4],
    inset: bool,
    sharp: bool,
    half: (f32, f32),
    sharpness: f32,
    min_edge: f32,
    reach: [f32; 4],
    exponent: [f32; 4],
    scale: [f32; 4],
}

impl From<&Shadow> for ShadowShape {
    fn from(shadow: &Shadow) -> Self {
        let shape = Area::from(shadow.shape_bounds);
        let shape_radii = radii(shadow.shape_corner_radii);
        let s = (shadow.blur_radius.0 * SQRT_2).max(1e-6);
        let sharpness = 1. / s;
        let min_edge = shape.width.min(shape.height);
        let widest = 0.5 * min_edge;
        let near = shape_radii.map(|r| (r * r + 1.15 * 1.15 * s * s).sqrt().min(widest));
        let reach = shape_radii.map(|r| (r * r + 4. * s * s).sqrt().min(widest));
        let (half_x, half_y) = (
            0.5 * sharpness * shape.width,
            0.5 * sharpness * shape.height,
        );
        let delta = 1.25 * s * ((-half_x * half_x).exp() - (-half_y * half_y).exp());
        let (width, height) = (shape.width + delta.min(0.), shape.height - delta.max(0.));
        Self {
            color: shadow.color.into(),
            area: shadow.bounds.into(),
            radii: radii(shadow.corner_radii),
            shape,
            shape_radii,
            inset: shadow.inset.as_bool(),
            sharp: shadow.blur_radius.0 == 0.,
            half: (0.5 * width, 0.5 * height),
            sharpness,
            min_edge,
            reach,
            exponent: std::array::from_fn(|at| 2. * reach[at] / near[at]),
            scale: shape_radii.map(|r| 0.5 * erf7(sharpness * 0.5 * (width.max(height) - 0.5 * r))),
        }
    }
}

impl ShadowShape {
    pub fn at(&self, x: f32, y: f32) -> Ink {
        let mut alpha = if self.sharp {
            saturate(0.5 - distance(x, y, &self.shape, self.shape_radii))
        } else {
            self.blurred(
                x - self.shape.x - self.shape.width / 2.,
                y - self.shape.y - self.shape.height / 2.,
            )
        };
        if self.inset {
            alpha = (1. - alpha) * saturate(0.5 - distance(x, y, &self.area, self.radii));
        }
        alpha = saturate(self.color.a * alpha);
        if alpha > 0. && alpha < 1. {
            alpha = saturate(alpha + dither(x, y) * (0.5 / 255.));
        }
        Ink::new(self.color.with_alpha(alpha), 1.)
    }

    fn blurred(&self, x: f32, y: f32) -> f32 {
        let reach = pick(x, y, self.reach);
        let inner = (
            x.abs() - (self.half.0 - reach),
            y.abs() - (self.half.1 - reach),
        );
        let outer = (inner.0.max(0.), inner.1.max(0.));
        let outside = if outer.0 > 0. && outer.1 > 0. {
            let exponent = pick(x, y, self.exponent);
            (outer.0.powf(exponent) + outer.1.powf(exponent)).powf(1. / exponent)
        } else {
            outer.0 + outer.1
        };
        let d = outside + inner.0.max(inner.1).min(0.) - reach;
        let s = self.sharpness;
        pick(x, y, self.scale) * (erf7(s * (self.min_edge + d)) - erf7(s * d))
    }
}

/// The line under misspelled text.
#[derive(Debug)]
pub(crate) struct WaveShape {
    color: Color,
    x: f32,
    y: f32,
    half_thickness: f32,
    frequency: f32,
    amplitude: f32,
}

impl From<&Underline> for WaveShape {
    fn from(underline: &Underline) -> Self {
        let area = Area::from(underline.bounds);
        let wave = underline.wave_thickness.0;
        Self {
            color: underline.color.into(),
            x: area.x,
            y: area.y + area.height * 0.5,
            half_thickness: underline.thickness.0 * 0.5,
            frequency: PI * 2. * wave / (area.height * area.height),
            amplitude: wave * 0.8,
        }
    }
}

impl WaveShape {
    pub fn at(&self, x: f32, y: f32) -> Ink {
        let (sin, cos) = ((x - self.x) * self.frequency).sin_cos();
        let slope = cos * self.amplitude * self.frequency;
        let distance = (y - self.y - sin * self.amplitude) / (1. + slope * slope).sqrt();
        let alpha = saturate(0.5 - (distance.abs() - self.half_thickness));
        Ink::new(self.color, alpha * self.color.a)
    }
}

/// A filled path and its tiles.
pub(crate) struct PathShape {
    pub area: Area,
    pub fill: Fill,
    pub even_odd: bool,
    pub tiles: Vec<PathTile>,
    pub curves: Vec<PathCurve>,
}

impl PathShape {
    pub fn new(paint: &PathPaint, tiles: Vec<PathTile>, curves: Vec<PathCurve>) -> Self {
        Self {
            area: paint.bounds.into(),
            fill: (&paint.color).into(),
            even_odd: paint.even_odd.as_bool(),
            tiles,
            curves,
        }
    }

    pub fn at(&self, tile: &PathTile, x: f32, y: f32) -> Ink {
        let coverage = self.coverage(tile, x, y);
        if coverage == 0. {
            return Ink::new(Color::default(), 0.);
        }
        Ink::new(self.fill.at(x, y, &self.area), coverage)
    }

    fn coverage(&self, tile: &PathTile, x: f32, y: f32) -> f32 {
        let mut winding = (tile.backdrop as f32, tile.backdrop as f32);
        let mut weight = (0., 0.);
        let start = tile.curve_start as usize;
        for curve in &self.curves[start..start + tile.curve_count as usize] {
            if curve.p0.x.min(curve.p1.x) >= x + 0.5 {
                break;
            }
            if curve.p0.y < y + 0.5 {
                wind(curve, x, y, &mut winding, &mut weight);
                for (end, step) in [(curve.p0, curve.sign), (curve.p1, -curve.sign)] {
                    // The backdrop is the winding at the tile's corner; this is what changes on the
                    // way from there.
                    if end.x <= tile.reference.x {
                        let crossed = |at: f32| if end.y <= at { 1. } else { 0. };
                        winding.0 -= step * (crossed(y) - crossed(tile.reference.y));
                    }
                    if end.y <= tile.reference.y && end.x <= x {
                        winding.1 += step;
                    }
                }
            }
        }
        let weighed = (winding.0 * weight.0 + winding.1 * weight.1).abs()
            / f32::max(weight.0 + weight.1, 1. / 65536.);
        let coverage = weighed.max(winding.0.abs().min(winding.1.abs()));
        if self.even_odd {
            1. - (1. - (coverage * 0.5).fract() * 2.).abs()
        } else {
            saturate(coverage)
        }
    }
}

fn root(a: f32, b: f32, c: f32, direction: f32) -> f32 {
    let denominator = b + direction * (b * b - 4. * a * c).max(0.).sqrt();
    if denominator == 0. {
        0.
    } else {
        saturate(-2. * c / denominator)
    }
}

// Coverage estimate adapted from https://github.com/EricLengyel/Slug/blob/be3c13eb7d63f9e8aa5c583e42d92c374cb91d98/SlugPixelShader.hlsl
// Copyright (c) 2017 Eric Lengyel.
// Licensed under the MIT license.
fn wind(curve: &PathCurve, x: f32, y: f32, winding: &mut (f32, f32), weight: &mut (f32, f32)) {
    let (p0, p1, a, b) = (curve.p0, curve.p1, curve.a, curve.b);
    if p0.y <= y && y < p1.y {
        if p0.x.max(p1.x) <= x - 0.5 {
            winding.0 += curve.sign;
        } else {
            let t = root(a.y, b.y, p0.y - y, 1.);
            let distance = x - ((a.x * t + b.x) * t + p0.x);
            winding.0 += curve.sign * saturate(distance + 0.5);
            weight.0 = weight.0.max(saturate(1. - 2. * distance.abs()));
        }
    }
    if p0.x.min(p1.x) <= x && x < p0.x.max(p1.x) {
        let direction = if p1.x > p0.x { 1. } else { -1. };
        if p1.y <= y - 0.5 {
            winding.1 -= curve.sign * direction;
        } else if p0.y < y + 0.5 {
            let t = root(a.x, b.x, p0.x - x, direction);
            let distance = y - ((a.y * t + b.y) * t + p0.y);
            winding.1 -= curve.sign * direction * saturate(distance + 0.5);
            weight.1 = weight.1.max(saturate(1. - 2. * distance.abs()));
        }
    }
}
