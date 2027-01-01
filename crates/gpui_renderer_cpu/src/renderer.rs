use crate::{
    CpuAtlas, Rect,
    color::TextTuning,
    damage::{BAND, Bands, Mark, compare},
    paint::{Target, paint},
    plan::Plan,
};
use gpui::{DevicePixels, Scene, Size, TrimLevel};
use std::{
    rc::Rc,
    sync::{Mutex, OnceLock, PoisonError},
};

/// Starting a thread for fewer pixels takes longer than painting them.
const PIXELS_PER_THREAD: usize = 250_000;

/// A frame is done in time with a few, and the app has other work for the rest.
const MAX_THREADS: usize = 3;

fn threads() -> usize {
    static THREADS: OnceLock<usize> = OnceLock::new();
    *THREADS.get_or_init(|| {
        std::thread::available_parallelism().map_or(1, |count| count.get().min(MAX_THREADS))
    })
}

/// The parts of a buffer that don't show the newest frame.
#[derive(Clone, Debug, Default)]
pub struct Damage(pub(crate) Bands);

impl Damage {
    /// Every pixel of a buffer, as when it is new.
    pub fn all(size: Size<DevicePixels>) -> Self {
        Self(Bands::all(size.width.0, size.height.0))
    }

    /// No pixel, as when a buffer was just painted.
    pub fn none(size: Size<DevicePixels>) -> Self {
        Self(Bands::clean(size.width.0, size.height.0))
    }

    /// Adds another frame's damage.
    pub fn merge(&mut self, other: &Self) {
        self.0.merge(&other.0);
    }

    /// Whether the buffer shows the newest frame.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The same as rectangles, for the compositor.
    pub fn rects(&self) -> Vec<Rect> {
        self.0.rects()
    }
}

/// Draws one window's scenes into memory.
pub struct CpuRenderer {
    atlas: Rc<CpuAtlas>,
    tuning: TextTuning,
    plan: Plan,
    shown: Vec<Mark>,
    size: Size<DevicePixels>,
}

impl Default for CpuRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl CpuRenderer {
    /// A renderer that has drawn nothing yet.
    pub fn new() -> Self {
        Self {
            atlas: CpuAtlas::new(),
            tuning: TextTuning::from_env(),
            plan: Plan::default(),
            shown: Vec::new(),
            size: Size::default(),
        }
    }

    /// Where the window puts its glyphs and images.
    pub fn sprite_atlas(&self) -> Rc<CpuAtlas> {
        self.atlas.clone()
    }

    /// Takes the next frame's scene and says where it differs from the last one.
    pub fn prepare(&mut self, scene: &Scene, size: Size<DevicePixels>) -> Damage {
        let (width, height) = (size.width.0, size.height.0);
        std::mem::swap(&mut self.shown, &mut self.plan.marks);
        self.plan
            .build(scene, &self.atlas, &self.tuning, width, height);
        if std::mem::replace(&mut self.size, size) != size {
            return Damage::all(size);
        }
        let mut bands = Bands::clean(width, height);
        compare(&self.shown, &self.plan.marks, &mut bands);
        Damage(bands)
    }

    /// Brings the damaged parts of a buffer up to the prepared frame. `stride` is in pixels, which are
    /// premultiplied with blue lowest and alpha highest.
    pub fn paint(&self, pixels: &mut [u32], stride: usize, damage: &Damage) {
        let (mut areas, mut count) = (Vec::new(), 0);
        damage.0.each(|area| {
            count += (area.right - area.left) as usize * (area.bottom - area.top) as usize;
            areas.push(area);
        });
        let items = &self.plan.items;
        let rows = stride * BAND as usize;
        let mut bands = pixels.chunks_mut(rows).enumerate();
        let mut work = areas.into_iter().filter_map(|area| {
            let (_, pixels) = bands.find(|(at, _)| *at == (area.top / BAND) as usize)?;
            let top = area.top;
            Some((
                Target {
                    pixels,
                    stride,
                    top,
                },
                area,
            ))
        });
        let workers = (count / PIXELS_PER_THREAD).min(threads());
        if workers < 2 {
            return work.for_each(|(mut target, area)| paint(items, &mut target, &area));
        }
        let work = Mutex::new(work);
        let paint_some = || {
            loop {
                let next = work.lock().unwrap_or_else(PoisonError::into_inner).next();
                let Some((mut target, area)) = next else {
                    return;
                };
                paint(items, &mut target, &area);
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..workers {
                // Without a thread to help, this one paints it all.
                let _ = std::thread::Builder::new().spawn_scoped(scope, &paint_some);
            }
            paint_some();
        });
    }

    /// Gives back what the next frame can make again.
    pub fn trim_memory(&mut self, _level: TrimLevel) {
        self.plan.trim();
        self.shown.shrink_to_fit();
    }
}
