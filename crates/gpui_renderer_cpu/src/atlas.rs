//! Tiles as plain bytes, each in an allocation of its own: nothing is packed, uploaded or left over.
use anyhow::{Result, ensure};
use gpui::{
    AtlasBackend, AtlasInvalidationFlag, AtlasKey, AtlasState, AtlasTextureId, AtlasTextureKind,
    AtlasTile, Bounds, DevicePixels, PlatformAtlas, Point, Size, TileId,
};
use std::{borrow::Cow, cell::RefCell, rc::Rc, sync::Arc};

/// The bytes of one tile: coverage for a glyph, BGRA for anything else.
pub(crate) struct Texels {
    /// Never used twice, so a slot given to another tile shows as a change.
    pub serial: u64,
    pub width: usize,
    pub height: usize,
    pub bytes: Box<[u8]>,
}

#[derive(Default)]
struct Tiles {
    slots: Vec<Option<Arc<Texels>>>,
    free: Vec<u32>,
    serial: u64,
    bytes: usize,
}

impl AtlasBackend for Tiles {
    fn insert(
        &mut self,
        kind: AtlasTextureKind,
        _is_image: bool,
        size: Size<DevicePixels>,
        bytes: &[u8],
    ) -> Result<AtlasTile> {
        let (width, height) = (size.width.0.max(0) as usize, size.height.0.max(0) as usize);
        let depth = if kind == AtlasTextureKind::Monochrome {
            1
        } else {
            4
        };
        ensure!(
            bytes.len() >= width * height * depth,
            "a {width}x{height} tile of {} bytes",
            bytes.len()
        );
        self.serial += 1;
        self.bytes += width * height * depth;
        let texels = Arc::new(Texels {
            serial: self.serial,
            width,
            height,
            bytes: bytes[..width * height * depth].into(),
        });
        let index = self.free.pop().unwrap_or_else(|| {
            self.slots.push(None);
            self.slots.len() as u32 - 1
        });
        self.slots[index as usize] = Some(texels);
        Ok(AtlasTile {
            // One texture for every tile, so neighbours stay one batch; the tile names its slot.
            texture_id: AtlasTextureId { index: 0, kind },
            tile_id: TileId(index),
            padding: 0,
            bounds: Bounds {
                origin: Point::default(),
                size,
            },
        })
    }

    fn remove(&mut self, tile: AtlasTile) {
        let index = tile.tile_id.0;
        if let Some(texels) = self.slots.get_mut(index as usize).and_then(Option::take) {
            self.bytes -= texels.bytes.len();
            self.free.push(index);
        }
    }

    fn texture_bytes(&self, _id: AtlasTextureId) -> usize {
        self.bytes
    }
}

/// The window's glyphs, icons and pictures.
pub struct CpuAtlas {
    state: RefCell<AtlasState<Tiles>>,
    glyphs_invalidated: AtlasInvalidationFlag,
}

impl CpuAtlas {
    pub(crate) fn new() -> Rc<Self> {
        let state = AtlasState::new(Tiles::default());
        Rc::new(Self {
            glyphs_invalidated: state.glyphs_invalidated_flag(),
            state: RefCell::new(state),
        })
    }

    /// Shared, so threads can read a frame's tiles without the atlas.
    pub(crate) fn texels(&self, tile: &AtlasTile) -> Option<Arc<Texels>> {
        let state = self.state.borrow();
        state.backend.slots.get(tile.tile_id.0 as usize)?.clone()
    }
}

impl PlatformAtlas for CpuAtlas {
    fn max_texture_dimension(&self) -> DevicePixels {
        DevicePixels(16384)
    }

    fn get_or_insert_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>> {
        self.state.borrow_mut().get_or_insert_with(key, build)
    }

    fn get_or_insert_svg_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<gpui::SvgAtlasRaster<'a>>>,
    ) -> Result<Option<gpui::SvgAtlasTile>> {
        self.state.borrow_mut().get_or_insert_svg_with(key, build)
    }

    fn remove(&self, key: &AtlasKey) {
        self.state.borrow_mut().remove(key);
    }

    fn remove_where(&self, predicate: &mut dyn FnMut(&AtlasKey) -> bool) {
        self.state.borrow_mut().remove_where(predicate);
    }

    fn mark_used(&self, draw_id: u64, tiles: &mut dyn Iterator<Item = AtlasTile>) {
        self.state.borrow_mut().mark_used(draw_id, tiles);
    }

    fn evict_unused(&self, oldest_kept: u64) -> usize {
        self.state.borrow_mut().evict_unused(oldest_kept)
    }

    fn texture_bytes(&self, texture_id: AtlasTextureId) -> usize {
        self.state.borrow().texture_bytes(texture_id)
    }

    fn take_glyphs_invalidated(&self) -> bool {
        self.glyphs_invalidated.take()
    }

    fn generation(&self) -> Option<u64> {
        Some(self.state.borrow().generation())
    }

    fn snapshot_generation(&self) -> Option<u64> {
        Some(self.state.borrow().snapshot_generation())
    }
}
