//! The hardware probe checks one known image through the same pixel path as a video.
use crate::ProbeImage;
use skia_safe::{
    surfaces, AlphaType, Color, ColorType, Data, Image, ImageInfo, Paint, Rect, Surface,
};
use std::{
    fs,
    io::Read,
    path::Path,
    time::{Duration, Instant},
};

const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_FRAME_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct RenderStats {
    pub frames: u64,
    pub image_prepare: Duration,
    pub composition: Duration,
    pub readback: Duration,
}

pub struct Renderer {
    width: u32,
    height: u32,
    surface: Surface,
    probe: Option<ProbeImage>,
    prepared: Option<Image>,
    profiling: bool,
    stats: RenderStats,
}

impl Renderer {
    pub fn new(width: u32, height: u32, probe: Option<ProbeImage>) -> Result<Self, String> {
        Self::new_with_surface(width, height, probe, || {
            surface(width as i32, height as i32, MAX_FRAME_BYTES)
        })
    }

    fn new_with_surface(
        width: u32,
        height: u32,
        probe: Option<ProbeImage>,
        create_surface: impl FnOnce() -> Result<Surface, String>,
    ) -> Result<Self, String> {
        raster_bytes(width as f32, height as f32, MAX_FRAME_BYTES)?;
        if let Some(image) = &probe {
            validate_image(image)?;
            raster_bytes(
                image.width * width as f32 / 1920.0,
                image.height * height as f32 / 1080.0,
                MAX_IMAGE_BYTES,
            )?;
        }
        Ok(Self {
            width,
            height,
            surface: create_surface()?,
            probe,
            prepared: None,
            profiling: false,
            stats: RenderStats::default(),
        })
    }

    #[cfg(feature = "vulkan")]
    pub(super) fn new_gpu_scene(
        width: u32,
        height: u32,
        probe: Option<ProbeImage>,
    ) -> Result<Self, String> {
        // A target is borrowed only for a render call. Keep a four-byte raster
        // placeholder between calls, never a CPU-sized video frame.
        Self::new_with_surface(width, height, probe, || surface(1, 1, 4))
    }

    #[cfg(feature = "vulkan")]
    pub(super) fn compose_gpu(
        &mut self,
        time: f64,
        background: Color,
        context: &mut skia_safe::gpu::DirectContext,
        target: Surface,
        sync_cpu: skia_safe::gpu::SyncCpu,
    ) -> Result<(Surface, Duration, Duration), String> {
        let placeholder = std::mem::replace(&mut self.surface, target);
        let start = Instant::now();
        let before = self.stats.image_prepare;
        let result = self.compose_with_backend(
            time,
            self.profiling,
            background,
            &mut SurfaceFactory::vulkan(context),
        );
        let composition = start.elapsed();
        if self.profiling {
            let preparation = self.stats.image_prepare - before;
            self.stats.composition += composition.saturating_sub(preparation);
        }
        let start = Instant::now();
        // The caller connects these writes to its media-frame timeline on the
        // same queue and retains the image until all GPU consumers finish.
        context.flush_and_submit_surface(&mut self.surface, sync_cpu);
        let submitted = start.elapsed();
        let target = std::mem::replace(&mut self.surface, placeholder);
        result?;
        if context.abandoned() {
            return Err("Skia Vulkan context was abandoned while rendering".into());
        }
        self.stats.frames += 1;
        Ok((target, composition, submitted))
    }

    pub fn set_profiling(&mut self, enabled: bool) {
        self.profiling = enabled;
    }

    pub fn stats(&self) -> RenderStats {
        self.stats.clone()
    }

    /// Straight (unpremultiplied) RGBA8888, tightly packed row-major.
    pub fn frame(&mut self, time: f64) -> Result<Vec<u8>, String> {
        let mut bytes = vec![0; self.width as usize * self.height as usize * 4];
        let profile = self.profiling;
        let started = profile.then(Instant::now);
        let preparation = self.stats.image_prepare;
        let result = self.compose_with_backend(
            time,
            profile,
            Color::TRANSPARENT,
            &mut SurfaceFactory::raster(),
        );
        if let Some(started) = started {
            let nested = self.stats.image_prepare - preparation;
            self.stats.composition += started.elapsed().saturating_sub(nested);
        }
        result?;
        let started = profile.then(Instant::now);
        let info = ImageInfo::new(
            (self.width as i32, self.height as i32),
            ColorType::RGBA8888,
            AlphaType::Unpremul,
            None,
        );
        let read = self
            .surface
            .read_pixels(&info, &mut bytes, self.width as usize * 4, (0, 0));
        if let Some(started) = started {
            self.stats.readback += started.elapsed();
        }
        if !read {
            return Err("Skia straight RGBA readback failed".into());
        }
        self.stats.frames += 1;
        Ok(bytes)
    }

    fn prepare_probe(
        &self,
        event: &ProbeImage,
        backend: &mut SurfaceFactory<'_>,
    ) -> Result<Image, String> {
        let bytes = read_bounded(&event.path, 32 * 1024 * 1024)?;
        let image = Image::from_encoded(Data::new_copy(&bytes))
            .ok_or_else(|| format!("Cannot decode {}", event.path.display()))?;
        raster_bytes(image.width() as f32, image.height() as f32, MAX_IMAGE_BYTES)?;
        let image = image
            .make_raster_image(None, None)
            .ok_or_else(|| format!("Cannot decode pixels of {}", event.path.display()))?;
        let size = (
            event.width * self.width as f32 / 1920.0,
            event.height * self.height as f32 / 1080.0,
        );
        let (w, h, _) = raster_bytes(size.0, size.1, MAX_IMAGE_BYTES)?;
        let mut output = backend.allocate(w, h, MAX_IMAGE_BYTES)?;
        // Center the decoded probe without changing its aspect ratio.
        let scale = (w as f32 / image.width() as f32).min(h as f32 / image.height() as f32);
        let content = (image.width() as f32 * scale, image.height() as f32 * scale);
        output.canvas().draw_image_rect(
            &image,
            None,
            Rect::from_xywh(
                (w as f32 - content.0) / 2.0,
                (h as f32 - content.1) / 2.0,
                content.0,
                content.1,
            ),
            &Paint::default(),
        );
        Ok(output.image_snapshot())
    }

    fn compose_with_backend(
        &mut self,
        time: f64,
        profile: bool,
        background: Color,
        backend: &mut SurfaceFactory<'_>,
    ) -> Result<(), String> {
        if !time.is_finite() {
            return Err("Frame time must be finite".into());
        }
        self.surface.canvas().clear(background);
        let Some(probe) = &self.probe else {
            return Ok(());
        };
        if time < probe.start || time >= probe.end {
            return Ok(());
        }
        let image = if let Some(image) = &self.prepared {
            image
        } else {
            let started = profile.then(Instant::now);
            let image = self.prepare_probe(probe, backend)?;
            if let Some(started) = started {
                self.stats.image_prepare += started.elapsed();
            }
            self.prepared.insert(image)
        };
        let x = probe.position.0 * self.width as f32 / 1920.0;
        let y = probe.position.1 * self.height as f32 / 1080.0;
        let mut paint = Paint::default();
        paint.set_alpha_f(probe.opacity);
        self.surface
            .canvas()
            .draw_image(image, (x, y), Some(&paint));
        Ok(())
    }
}

#[cfg(test)]
mod tests;

fn validate_image(e: &ProbeImage) -> Result<(), String> {
    if !e.start.is_finite()
        || !e.end.is_finite()
        || e.start < 0.0
        || e.end <= e.start
        || !e.position.0.is_finite()
        || !e.position.1.is_finite()
        || !(0.0..=1.0).contains(&e.opacity)
    {
        return Err("Invalid hardware probe image".into());
    }
    Ok(())
}

fn raster_bytes(width: f32, height: f32, limit: usize) -> Result<(i32, i32, usize), String> {
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || width > 16384.0
        || height > 16384.0
    {
        return Err(format!("Unsafe raster dimensions {width}x{height}"));
    }
    let (w, h) = (width.ceil() as i32, height.ceil() as i32);
    let bytes = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or("Raster size overflow")?;
    if bytes > limit {
        return Err(format!(
            "Raster {w}x{h} exceeds {limit}-byte allocation limit"
        ));
    }
    Ok((w, h, bytes))
}

struct SurfaceFactory<'a> {
    #[cfg(feature = "vulkan")]
    context: Option<&'a mut skia_safe::gpu::DirectContext>,
    _lifetime: std::marker::PhantomData<&'a ()>,
}

impl<'a> SurfaceFactory<'a> {
    fn raster() -> Self {
        Self {
            #[cfg(feature = "vulkan")]
            context: None,
            _lifetime: std::marker::PhantomData,
        }
    }

    #[cfg(feature = "vulkan")]
    fn vulkan(context: &'a mut skia_safe::gpu::DirectContext) -> Self {
        Self {
            context: Some(context),
            _lifetime: std::marker::PhantomData,
        }
    }

    fn allocate(&mut self, w: i32, h: i32, limit: usize) -> Result<Surface, String> {
        #[cfg(feature = "vulkan")]
        if let Some(context) = self.context.as_deref_mut() {
            raster_bytes(w as f32, h as f32, limit)?;
            let info = ImageInfo::new((w, h), ColorType::BGRA8888, AlphaType::Premul, None);
            let mut surface = skia_safe::gpu::surfaces::render_target(
                context,
                skia_safe::gpu::Budgeted::Yes,
                &info,
                Some(0),
                Some(skia_safe::gpu::SurfaceOrigin::TopLeft),
                None,
                Some(false),
                Some(false),
            )
            .ok_or("Cannot allocate Skia Vulkan sprite surface")?;
            surface.canvas().clear(Color::TRANSPARENT);
            return Ok(surface);
        }
        surface(w, h, limit)
    }
}

fn surface(w: i32, h: i32, limit: usize) -> Result<Surface, String> {
    raster_bytes(w as f32, h as f32, limit)?;
    // Readback requests straight RGBA explicitly on every platform.
    let mut surface =
        surfaces::raster_n32_premul((w, h)).ok_or("Cannot allocate CPU Skia raster")?;
    surface.canvas().clear(Color::TRANSPARENT);
    Ok(surface)
}

fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if file.metadata().map_err(|e| e.to_string())?.len() > limit as u64 {
        return Err(format!(
            "{} exceeds {limit}-byte file limit",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("File grew past allocation limit while reading".into());
    }
    Ok(bytes)
}
