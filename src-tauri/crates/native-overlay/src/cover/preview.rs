//! JPEG previews and contact sheets for saved main-track projects.
use super::*;

pub struct PreviewFrame {
    surface: skia_safe::Surface,
}

impl PreviewFrame {
    /// Read explicit RGBA bytes so luma weights do not depend on platform byte order.
    pub fn luma(&mut self) -> Result<Vec<u8>> {
        use skia_safe::{AlphaType, ColorType, ImageInfo};
        let (w, h) = (self.surface.width(), self.surface.height());
        let info = ImageInfo::new((w, h), ColorType::RGBA8888, AlphaType::Premul, None);
        let mut pixels = vec![0; (w * h * 4) as usize];
        if !self
            .surface
            .read_pixels(&info, &mut pixels, w as usize * 4, (0, 0))
        {
            return Err("无法读取预览图像素".into());
        }
        Ok(pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|rgba| {
                ((54 * u32::from(rgba[0]) + 183 * u32::from(rgba[1]) + 19 * u32::from(rgba[2]))
                    >> 8) as u8
            })
            .collect())
    }

    /// Center the main video on black, preserving its aspect ratio.
    pub fn new((width, height): (u32, u32), main: Option<&[u8]>) -> Result<Self> {
        if width.min(height) == 0 || width.max(height) > 2048 {
            return Err("无效的预览画布尺寸".into());
        }
        let mut surface =
            surfaces::raster_n32_premul((width as i32, height as i32)).ok_or("无法分配预览画布")?;
        let canvas = surface.canvas();
        canvas.clear(Color::BLACK);
        let (w, h) = (width as f32, height as f32);
        if let Some(main) = main {
            let image = decode_image(main, EncodedImageFormat::JPEG, 2048)?;
            let (iw, ih) = (image.width() as f32, image.height() as f32);
            let k = (w / iw).min(h / ih);
            let rect = Rect::from_xywh((w - iw * k) / 2., (h - ih * k) / 2., iw * k, ih * k);
            draw_image(canvas, &image, rect, &Paint::default());
        }
        Ok(Self { surface })
    }

    /// Copy a tile without an intermediate JPEG round trip.
    pub fn tile(&mut self, mut picture: Self, (x, y): (u32, u32)) {
        let image = picture.surface.image_snapshot();
        self.surface
            .canvas()
            .draw_image(&image, (x as f32, y as f32), None);
    }

    pub fn jpeg(mut self) -> Result<Vec<u8>> {
        self.surface
            .image_snapshot()
            .encode(None, EncodedImageFormat::JPEG, 85)
            .map(|data| data.as_bytes().to_vec())
            .ok_or_else(|| "预览图 JPEG 编码失败".into())
    }
}
