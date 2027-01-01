//! Colors as the compositor takes them: premultiplied, eight bits a channel, alpha highest.
use gpui::{Hsla, Rgba};

/// Two channels share a word with room between them, so one multiply serves both.
const PAIR: u32 = 0x00ff_00ff;
const HALF: u32 = 0x0080_0080;

/// A straight color.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl From<Hsla> for Color {
    fn from(color: Hsla) -> Self {
        let Rgba { r, g, b, a } = color.into();
        Self { r, g, b, a }
    }
}

impl Color {
    pub fn with_alpha(self, a: f32) -> Self {
        Self { a, ..self }
    }

    /// `above` over this one, both straight.
    pub fn under(self, above: Self) -> Self {
        let a = above.a + self.a * (1. - above.a);
        if a <= 0. {
            return Self::default();
        }
        let mix = |below: f32, above_channel: f32| {
            (above_channel * above.a + below * self.a * (1. - above.a)) / a
        };
        Self {
            r: mix(self.r, above.r),
            g: mix(self.g, above.g),
            b: mix(self.b, above.b),
            a,
        }
    }
}

/// A color ready to blend: each channel times its alpha in 8.8 fixed point, and what it lets through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Ink {
    red_blue: u32,
    alpha_green: u32,
    through: u32,
}

impl Ink {
    pub fn new(color: Color, coverage: f32) -> Self {
        let alpha = (color.a * coverage).clamp(0., 1.);
        let through = ((1. - alpha) * 256. + 0.5) as u32;
        // No channel may exceed what `through` leaves room for, or a sum would run into its neighbour.
        let room = (256 - through) * 255;
        let channel = |value: f32| ((value.clamp(0., 1.) * alpha * 65280. + 0.5) as u32).min(room);
        Self {
            red_blue: channel(color.r) << 16 | channel(color.b),
            alpha_green: channel(1.) << 16 | channel(color.g),
            through,
        }
    }

    /// A straight texel, shown by so many 256ths.
    #[inline(always)]
    pub fn from_texel(texel: u32, shown: u32) -> Self {
        let alpha = ((texel >> 24) * shown + 127) / 255;
        Self {
            red_blue: (texel & PAIR) * alpha,
            alpha_green: (texel >> 8 & 0xff | 0x00ff_0000) * alpha,
            through: 256 - alpha,
        }
    }

    /// The same ink, covering only some of the pixel.
    pub fn scaled(self, shown: f32) -> Self {
        let shown = (shown * 256.).round() as u32;
        let through = 256 - ((256 - self.through) * shown >> 8);
        // Rounding may not leave a channel more than `through` has room for.
        let room = (256 - through) * 255;
        let scale = |pair: u32| {
            let scale = |channel: u32| (channel * shown >> 8).min(room);
            scale(pair >> 16) << 16 | scale(pair & 0xffff)
        };
        Self {
            red_blue: scale(self.red_blue),
            alpha_green: scale(self.alpha_green),
            through,
        }
    }

    pub fn is_opaque(self) -> bool {
        self.through == 0
    }

    pub fn is_clear(self) -> bool {
        self.through == 256
    }

    #[inline(always)]
    pub fn over(self, below: u32) -> u32 {
        let red_blue = (below & PAIR) * self.through + self.red_blue + HALF;
        let alpha_green = (below >> 8 & PAIR) * self.through + self.alpha_green + HALF;
        (red_blue >> 8 & PAIR) | (alpha_green & !PAIR)
    }

    pub fn fill(self, pixels: &mut [u32]) {
        if self.is_opaque() {
            pixels.fill(self.over(0));
        } else if !self.is_clear() {
            for pixel in pixels {
                *pixel = self.over(*pixel);
            }
        }
    }
}

/// How text coverage is corrected for its color, as the shaders do it.
#[derive(Clone, Copy)]
pub(crate) struct TextTuning {
    pub gamma: [f32; 4],
    pub contrast: f32,
}

impl TextTuning {
    pub fn from_env() -> Self {
        let read = |name: &str| std::env::var(name).ok()?.parse::<f32>().ok();
        let gamma = read("GPUI_FONTS_GAMMA").unwrap_or(1.8).clamp(1., 2.2);
        let contrast = read("GPUI_FONTS_GRAYSCALE_ENHANCED_CONTRAST").unwrap_or(1.);
        Self {
            gamma: gpui::get_gamma_correction_ratios(gamma),
            contrast: contrast.max(0.),
        }
    }

    pub fn corrected(&self, coverage: f32, color: Color) -> f32 {
        let brightness = color.r * 0.30 + color.g * 0.59 + color.b * 0.11;
        let k = self.contrast * (4. * (0.75 - brightness)).clamp(0., 1.);
        let a = coverage * (k + 1.) / (coverage * k + 1.);
        let [g0, g1, g2, g3] = self.gamma;
        let correction = (g0 * brightness + g1) * a + (g2 * brightness + g3);
        a + a * (1. - a) * correction
    }

    /// The ink for every coverage a glyph's texel can hold.
    pub fn ramp(&self, color: Color) -> Box<[Ink; 256]> {
        let mut ramp = Box::new([Ink::default(); 256]);
        for (coverage, ink) in ramp.iter_mut().enumerate() {
            *ink = Ink::new(color, self.corrected(coverage as f32 / 255., color));
        }
        ramp
    }
}
