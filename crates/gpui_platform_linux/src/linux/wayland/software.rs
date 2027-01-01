//! Windows drawn on the processor and shown through shared memory.
use crate::linux::{Globals, WaylandClientStatePtr};
use anyhow::Context as _;
use gpui::{DevicePixels, GpuCompletion, GpuSpecs, PlatformAtlas, Scene, Size, TrimLevel};
use gpui_renderer_cpu::{CpuRenderer, Damage};
use gpui_renderer_wgpu::{FenceClock, WgpuRenderer};
use memmap2::MmapMut;
use std::{
    ffi::OsStr,
    fs::File,
    os::fd::{AsFd, FromRawFd},
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{wl_buffer, wl_shm, wl_surface},
};

/// `1` draws every window on the processor and `0` none, whatever the GPU is.
const SOFTWARE_RENDERER_VARIABLE: &str = "GPUI_SOFTWARE_RENDERER";

/// How many buffers a window may wait for. A compositor that copies them only ever needs one.
const MAX_BUFFERS: usize = 3;

fn asked_for(value: Option<&OsStr>) -> Option<bool> {
    value
        .filter(|value| !value.is_empty())
        .map(|value| value != "0")
}

/// What the environment asks for, if it does.
pub(super) fn requested() -> Option<bool> {
    static REQUESTED: OnceLock<Option<bool>> = OnceLock::new();
    *REQUESTED.get_or_init(|| asked_for(std::env::var_os(SOFTWARE_RENDERER_VARIABLE).as_deref()))
}

/// Whether there is no point in loading a GPU driver, which costs time and memory.
pub(crate) fn skips_gpu() -> bool {
    static SKIPS: OnceLock<bool> = OnceLock::new();
    *SKIPS.get_or_init(|| {
        requested().unwrap_or_else(|| {
            std::fs::read_dir("/dev/dri").is_ok_and(|entries| {
                !entries
                    .flatten()
                    .any(|entry| entry.file_name().as_encoded_bytes().starts_with(b"renderD"))
            })
        })
    })
}

/// Draws a window's frames, on the GPU or without one.
pub(super) enum WindowRenderer {
    Gpu(Box<WgpuRenderer>),
    Software(Box<SoftwareRenderer>),
}

impl WindowRenderer {
    pub fn drain_gpu_completions(&self) -> (Vec<GpuCompletion>, usize) {
        match self {
            Self::Gpu(renderer) => renderer.drain_gpu_completions(),
            Self::Software(_) => (Vec::new(), 0),
        }
    }

    pub fn track_gpu_completion(
        &mut self,
        frame_id: u64,
        submitted_at: Duration,
        clock: FenceClock,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) {
        if let Self::Gpu(renderer) = self {
            renderer.track_gpu_completion(frame_id, submitted_at, clock, wake);
        }
    }

    pub fn invalidate_damage(&mut self) {
        match self {
            Self::Gpu(renderer) => renderer.invalidate_damage(),
            Self::Software(renderer) => renderer.invalidated = true,
        }
    }

    pub fn update_drawable_size(&mut self, size: Size<DevicePixels>) {
        match self {
            Self::Gpu(renderer) => renderer.update_drawable_size(size),
            Self::Software(renderer) => renderer.size = size,
        }
    }

    pub fn update_transparency(&mut self, transparent: bool) {
        match self {
            Self::Gpu(renderer) => renderer.update_transparency(transparent),
            Self::Software(renderer) => renderer.transparent = transparent,
        }
    }

    pub fn set_subpixel_layout(&mut self, is_bgr: bool) {
        if let Self::Gpu(renderer) = self {
            renderer.set_subpixel_layout(is_bgr);
        }
    }

    pub fn trim_memory(&mut self, level: TrimLevel) {
        match self {
            Self::Gpu(renderer) => renderer.trim_memory(level),
            Self::Software(renderer) => renderer.renderer.trim_memory(level),
        }
    }

    pub fn needs_redraw(&mut self) -> bool {
        match self {
            Self::Gpu(renderer) => renderer.needs_redraw(),
            Self::Software(_) => false,
        }
    }

    pub fn draw(&mut self, scene: &Scene) -> bool {
        match self {
            Self::Gpu(renderer) => renderer.draw(scene),
            Self::Software(renderer) => renderer.draw(scene).unwrap_or_else(|error| {
                log::error!("failed to draw a window without a GPU: {error:#}");
                false
            }),
        }
    }

    pub fn sprite_atlas(&self) -> Rc<dyn PlatformAtlas> {
        match self {
            Self::Gpu(renderer) => renderer.sprite_atlas().clone(),
            Self::Software(renderer) => renderer.renderer.sprite_atlas(),
        }
    }

    pub fn gpu_specs(&self) -> Option<GpuSpecs> {
        match self {
            Self::Gpu(renderer) => renderer.gpu_specs(),
            Self::Software(_) => Some(GpuSpecs {
                is_software_emulated: true,
                device_name: "CPU".into(),
                driver_name: "gpui_renderer_cpu".into(),
                driver_info: String::new(),
            }),
        }
    }

    #[cfg(feature = "test-support")]
    pub fn render_to_image(
        &mut self,
        scene: &Scene,
        background: gpui::WindowBackgroundAppearance,
    ) -> anyhow::Result<gpui::BgraImage> {
        match self {
            Self::Gpu(renderer) => renderer.render_to_image(scene, background),
            Self::Software(renderer) => renderer.render_to_image(scene),
        }
    }
}

struct Buffer {
    buffer: wl_buffer::WlBuffer,
    pixels: MmapMut,
    size: Size<DevicePixels>,
    format: wl_shm::Format,
    /// The compositor may still read it.
    busy: Arc<AtomicBool>,
    /// Where it doesn't show the newest frame.
    stale: Damage,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

pub(super) struct SoftwareRenderer {
    renderer: CpuRenderer,
    surface: wl_surface::WlSurface,
    globals: Globals,
    size: Size<DevicePixels>,
    transparent: bool,
    buffers: Vec<Buffer>,
    /// The compositor can't be relied on to have kept the last frame.
    invalidated: bool,
}

impl SoftwareRenderer {
    pub fn new(
        surface: wl_surface::WlSurface,
        globals: Globals,
        size: Size<DevicePixels>,
        transparent: bool,
    ) -> Self {
        Self {
            renderer: CpuRenderer::new(),
            surface,
            globals,
            size,
            transparent,
            buffers: Vec::new(),
            invalidated: true,
        }
    }

    fn draw(&mut self, scene: &Scene) -> anyhow::Result<bool> {
        let size = self.size;
        if size.width.0 <= 0 || size.height.0 <= 0 {
            return Ok(false);
        }
        let format = if self.transparent {
            wl_shm::Format::Argb8888
        } else {
            wl_shm::Format::Xrgb8888
        };
        let fits = |buffer: &Buffer| buffer.size == size && buffer.format == format;
        let is_free = |buffer: &Buffer| !buffer.busy.load(Ordering::Acquire);
        self.buffers
            .retain(|buffer| fits(buffer) || !is_free(buffer));
        let usable = self
            .buffers
            .iter()
            .position(|buffer| fits(buffer) && is_free(buffer));
        if usable.is_none()
            && self.buffers.iter().filter(|buffer| fits(buffer)).count() >= MAX_BUFFERS
        {
            return Ok(false);
        }

        let mut damage = self.renderer.prepare(scene, size);
        for buffer in self.buffers.iter_mut().filter(|buffer| fits(buffer)) {
            buffer.stale.merge(&damage);
        }
        let at = match usable {
            Some(at) => at,
            None => {
                if self.buffers.is_empty() {
                    damage = Damage::all(size);
                }
                let buffer = Buffer::new(&self.globals, size, format)?;
                self.buffers.push(buffer);
                self.buffers.len() - 1
            }
        };
        if std::mem::take(&mut self.invalidated) {
            damage = Damage::all(size);
        }
        if !damage.is_empty() {
            let buffer = &mut self.buffers[at];
            let (_, pixels, _) = bytemuck::pod_align_to_mut::<u8, u32>(&mut buffer.pixels);
            self.renderer
                .paint(pixels, size.width.0 as usize, &buffer.stale);
            buffer.stale = Damage::none(size);
            buffer.busy.store(true, Ordering::Release);
            self.surface.attach(Some(&buffer.buffer), 0, 0);
            for rect in damage.rects() {
                self.surface.damage_buffer(
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                );
            }
        }
        self.surface.commit();
        Ok(true)
    }

    #[cfg(feature = "test-support")]
    fn render_to_image(&mut self, scene: &Scene) -> anyhow::Result<gpui::BgraImage> {
        let size = self.size;
        let damage = self.renderer.prepare(scene, size);
        for buffer in &mut self.buffers {
            buffer.stale.merge(&damage);
        }
        self.invalidated |= !damage.is_empty();
        let (width, height) = (size.width.0 as usize, size.height.0 as usize);
        let mut pixels = vec![0; width * height];
        self.renderer.paint(&mut pixels, width, &Damage::all(size));
        gpui::BgraImage::from_premultiplied_bgra(
            width as u32,
            height as u32,
            bytemuck::cast_slice(&pixels).to_vec(),
        )
    }
}

impl Buffer {
    fn new(
        globals: &Globals,
        size: Size<DevicePixels>,
        format: wl_shm::Format,
    ) -> anyhow::Result<Self> {
        let (width, height) = (size.width.0, size.height.0);
        let bytes = width
            .checked_mul(height)
            .and_then(|pixels| pixels.checked_mul(4))
            .context("the window is too large for shared memory")?;
        // SAFETY: the name is NUL-terminated and the flags ask for an owned descriptor.
        let fd = unsafe {
            libc::memfd_create(
                c"gpui-window".as_ptr(),
                libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error()).context("no memory for a window");
        }
        // SAFETY: nothing else owns the descriptor that was just returned.
        let file = unsafe { File::from_raw_fd(fd) };
        file.set_len(bytes as u64)?;
        let seals = libc::F_SEAL_SEAL | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;
        // SAFETY: the descriptor is open and F_ADD_SEALS reads only the mask.
        if unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, seals) } < 0 {
            return Err(std::io::Error::last_os_error()).context("can't fix a window's size");
        }
        // SAFETY: the seals keep the file from shrinking under the mapping. The compositor only reads
        // it, and no pixel is written before it gives the buffer back.
        let pixels = unsafe { MmapMut::map_mut(&file) }?;
        let busy = Arc::new(AtomicBool::new(false));
        let pool = globals
            .shm
            .create_pool(file.as_fd(), bytes, &globals.qh, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            width * 4,
            format,
            &globals.qh,
            busy.clone(),
        );
        pool.destroy();
        Ok(Self {
            buffer,
            pixels,
            size,
            format,
            busy,
            stale: Damage::all(size),
        })
    }
}

impl Dispatch<wl_buffer::WlBuffer, Arc<AtomicBool>> for WaylandClientStatePtr {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        busy: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            busy.store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::asked_for;
    use std::ffi::OsStr;

    #[test]
    fn the_environment_decides_only_if_it_says_something() {
        for (value, wanted) in [
            (None, None),
            (Some(""), None),
            (Some("0"), Some(false)),
            (Some("1"), Some(true)),
        ] {
            assert_eq!(asked_for(value.map(OsStr::new)), wanted, "{value:?}");
        }
    }
}
