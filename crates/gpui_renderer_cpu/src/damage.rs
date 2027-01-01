//! What changed since the last frame, kept per band of rows.
use gpui_util::collections::FxHashMap;

/// Rows per band: about a line of text, so a changed row repaints little beside itself.
pub(crate) const BAND: i32 = 32;

/// Whole pixels, its right and bottom edges left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    /// The first column.
    pub left: i32,
    /// The first row.
    pub top: i32,
    /// One past the last column.
    pub right: i32,
    /// One past the last row.
    pub bottom: i32,
}

impl Rect {
    /// Whether it holds no pixel.
    pub fn is_empty(&self) -> bool {
        self.left >= self.right || self.top >= self.bottom
    }

    pub(crate) fn intersect(&self, other: &Self) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    pub(crate) fn contains(&self, other: &Self) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }
}

/// The dirty columns of each band, as one span.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Bands {
    width: i32,
    height: i32,
    spans: Vec<(i32, i32)>,
}

impl Bands {
    pub fn clean(width: i32, height: i32) -> Self {
        let bands = (height.max(0) + BAND - 1) / BAND;
        Self {
            width,
            height,
            spans: vec![(0, 0); bands as usize],
        }
    }

    pub fn all(width: i32, height: i32) -> Self {
        let mut bands = Self::clean(width, height);
        bands.spans.fill((0, width));
        bands
    }

    pub fn add(&mut self, rect: Rect) {
        let window = Rect {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        };
        let rect = rect.intersect(&window);
        if rect.is_empty() {
            return;
        }
        for band in rect.top / BAND..=(rect.bottom - 1) / BAND {
            let span = &mut self.spans[band as usize];
            *span = if span.0 >= span.1 {
                (rect.left, rect.right)
            } else {
                (span.0.min(rect.left), span.1.max(rect.right))
            };
        }
    }

    pub fn merge(&mut self, other: &Self) {
        if (self.width, self.height) != (other.width, other.height) {
            *self = Self::all(self.width, self.height);
            return;
        }
        other.each(|rect| self.add(rect));
    }

    pub fn is_empty(&self) -> bool {
        self.spans.iter().all(|span| span.0 >= span.1)
    }

    /// One rectangle per dirty band, top to bottom.
    pub fn each(&self, mut visit: impl FnMut(Rect)) {
        for (band, &(left, right)) in self.spans.iter().enumerate() {
            if left < right {
                let top = band as i32 * BAND;
                visit(Rect {
                    left,
                    top,
                    right,
                    bottom: (top + BAND).min(self.height),
                });
            }
        }
    }

    /// As few rectangles as say the same: neighbours with one span are one.
    pub fn rects(&self) -> Vec<Rect> {
        let mut rects: Vec<Rect> = Vec::new();
        self.each(|rect| match rects.last_mut() {
            Some(last)
                if last.bottom == rect.top
                    && (last.left, last.right) == (rect.left, rect.right) =>
            {
                last.bottom = rect.bottom;
            }
            _ => rects.push(rect),
        });
        rects
    }
}

/// What one primitive looks like and where.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    pub look: u64,
    pub clip: Rect,
}

/// Marks every place where the frames differ. Primitives are matched in paint order, so one that changed
/// places with another counts as changed.
pub(crate) fn compare(before: &[Mark], now: &[Mark], bands: &mut Bands) {
    let same = |(a, b): &(&Mark, &Mark)| a == b;
    let start = before.iter().zip(now).take_while(same).count();
    let (before, now) = (&before[start..], &now[start..]);
    let end = before
        .iter()
        .rev()
        .zip(now.iter().rev())
        .take_while(same)
        .count();
    let (before, now) = (&before[..before.len() - end], &now[..now.len() - end]);

    let mut places: FxHashMap<(u64, i32, i32), Vec<u32>> = FxHashMap::default();
    for (at, mark) in before.iter().enumerate().rev() {
        let key = (mark.look, mark.clip.left, mark.clip.top);
        places.entry(key).or_default().push(at as u32);
    }
    let mut kept = 0;
    for mark in now {
        let key = (mark.look, mark.clip.left, mark.clip.top);
        let found = places.get_mut(&key).and_then(|found| {
            while found.last().is_some_and(|&at| (at as usize) < kept) {
                found.pop();
            }
            found.pop_if(|at| before[*at as usize] == *mark)
        });
        match found {
            Some(at) => {
                before[kept..at as usize]
                    .iter()
                    .for_each(|gone| bands.add(gone.clip));
                kept = at as usize + 1;
            }
            None => bands.add(mark.clip),
        }
    }
    before[kept..].iter().for_each(|gone| bands.add(gone.clip));
}
