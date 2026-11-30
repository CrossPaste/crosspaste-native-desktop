//! Linux image decoding and encoding backed by the pure-Rust `image` crate.
//!
//! Matches `MacosImageWriter`, `WindowsImageWriter`, and Kotlin's `DesktopImageHandler`:
//! writes PNG, JPEG, GIF, BMP, and TIFF (WebP is encoded by `crosspaste-app` via libwebp from
//! [`ImageWriter::decode_rgba`]). Formats without alpha (JPEG and BMP) composite transparent
//! pixels over opaque black before encoding.

use std::io::Cursor;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{ColorType, DynamicImage, ImageEncoder, ImageFormat, ImageReader, RgbImage};
use tracing::warn;

use crate::image::{ImageWriter, RgbaImage};

/// Maximum pixels decoded or allocated (16384 x 16384, 1 GiB RGBA), matching macOS and Windows.
const MAX_PIXELS: usize = 16384 * 16384;

/// Default JPEG quality (0..=100) for `write_image(..., "jpg" | "jpeg", ...)`.
const DEFAULT_JPEG_QUALITY: u8 = 85;

/// The Linux [`ImageWriter`] backed by pure-Rust codecs.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxImageWriter;

impl ImageWriter for LinuxImageWriter {
    fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool {
        let Some(encoded) = transcode(data, format) else {
            return false;
        };
        if let Some(parent) = path.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            warn!("Failed to create {}: {e}", parent.display());
            return false;
        }
        match std::fs::write(path, encoded) {
            Ok(()) => true,
            Err(e) => {
                warn!("Failed to write image {}: {e}", path.display());
                false
            }
        }
    }

    fn decode_rgba(&self, data: &[u8]) -> Option<RgbaImage> {
        let img = decode_bounded(data, MAX_PIXELS as u64)?;
        let rgba = img.to_rgba8();
        let (width, height) = rgba.dimensions();
        Some(RgbaImage {
            width,
            height,
            pixels: rgba.into_raw(),
        })
    }

    fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>> {
        let img = decode_bounded(data, MAX_PIXELS as u64)?;
        if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Some(data.to_vec());
        }
        encode_dynamic_png(&img)
    }

    fn encode_rgba_png(&self, image: &RgbaImage) -> Option<Vec<u8>> {
        encode_rgba_to_png(image)
    }

    fn encode_mcp_image(
        &self,
        path: &Path,
        max_edge: u32,
        max_source_pixels: u64,
        jpeg_quality: f32,
    ) -> Option<(Vec<u8>, &'static str)> {
        encode_mcp_image_linux(path, max_edge, max_source_pixels, jpeg_quality)
    }
}

/// Checks whether `data` can be decoded as a bounded image without overflowing `MAX_PIXELS`.
pub(crate) fn can_decode(data: &[u8]) -> bool {
    decode_bounded(data, MAX_PIXELS as u64).is_some()
}

/// Converts an X11 `_NET_WM_ICON` ARGB32 frame (`0xAARRGGBB` in host byte order) into PNG bytes.
pub(crate) fn encode_argb_icon_png(
    width: u32,
    height: u32,
    argb_pixels: &[u32],
) -> Option<Vec<u8>> {
    let pixel_count = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS || argb_pixels.len() != pixel_count {
        return None;
    }
    let len = pixel_count.checked_mul(4)?;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(len).ok()?;
    for &argb in argb_pixels {
        let a = ((argb >> 24) & 0xff) as u8;
        let r = ((argb >> 16) & 0xff) as u8;
        let g = ((argb >> 8) & 0xff) as u8;
        let b = (argb & 0xff) as u8;
        rgba.extend_from_slice(&[r, g, b, a]);
    }
    encode_rgba_to_png(&RgbaImage {
        width,
        height,
        pixels: rgba,
    })
}

/// Encodes straight 8-bit RGBA pixels as PNG bytes.
pub(crate) fn encode_rgba_to_png(image: &RgbaImage) -> Option<Vec<u8>> {
    let width = usize::try_from(image.width).ok()?;
    let height = usize::try_from(image.height).ok()?;
    let pixel_count = width.checked_mul(height)?;
    let byte_len = pixel_count.checked_mul(4)?;
    if pixel_count == 0 || pixel_count > MAX_PIXELS || image.pixels.len() != byte_len {
        return None;
    }
    let mut out = Vec::new();
    let encoder = PngEncoder::new(&mut out);
    encoder
        .write_image(
            &image.pixels,
            image.width,
            image.height,
            ColorType::Rgba8.into(),
        )
        .ok()?;
    Some(out)
}

fn target_format(format: &str) -> Option<ImageFormat> {
    Some(match format {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "bmp" => ImageFormat::Bmp,
        "tiff" => ImageFormat::Tiff,
        _ => return None,
    })
}

fn decode_bounded(data: &[u8], max_pixels: u64) -> Option<DynamicImage> {
    let reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let (w, h) = reader.into_dimensions().ok()?;
    let pixel_count = u64::from(w).checked_mul(u64::from(h))?;
    let cap = max_pixels.min(MAX_PIXELS as u64);
    if pixel_count == 0 || pixel_count > cap {
        return None;
    }
    ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()
}

/// Composites straight RGBA over opaque black (`(0, 0, 0)`), matching macOS/Windows/Kotlin.
fn flatten_over_black(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = Vec::with_capacity((w as usize).saturating_mul(h as usize).saturating_mul(3));
    for px in rgba.as_raw().as_chunks::<4>().0 {
        let a = u32::from(px[3]);
        if a == 255 {
            rgb.push(px[0]);
            rgb.push(px[1]);
            rgb.push(px[2]);
        } else if a == 0 {
            rgb.extend_from_slice(&[0, 0, 0]);
        } else {
            rgb.push(((u32::from(px[0]) * a + 127) / 255) as u8);
            rgb.push(((u32::from(px[1]) * a + 127) / 255) as u8);
            rgb.push(((u32::from(px[2]) * a + 127) / 255) as u8);
        }
    }
    RgbImage::from_raw(w, h, rgb).expect("RGB buffer length matches dimensions")
}

fn encode_dynamic_png(img: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    PngEncoder::new(&mut out)
        .write_image(rgba.as_raw(), w, h, ColorType::Rgba8.into())
        .ok()?;
    Some(out)
}

fn encode_rgb_jpeg(rgb: &RgbImage, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
    encoder
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ColorType::Rgb8.into(),
        )
        .ok()?;
    Some(out)
}

fn transcode(data: &[u8], format: &str) -> Option<Vec<u8>> {
    let target = target_format(format)?;
    let img = decode_bounded(data, MAX_PIXELS as u64)?;
    match target {
        ImageFormat::Png => encode_dynamic_png(&img),
        ImageFormat::Jpeg => {
            let rgb = flatten_over_black(&img);
            encode_rgb_jpeg(&rgb, DEFAULT_JPEG_QUALITY)
        }
        ImageFormat::Bmp => {
            let rgb = DynamicImage::ImageRgb8(flatten_over_black(&img));
            let mut out = Cursor::new(Vec::new());
            rgb.write_to(&mut out, ImageFormat::Bmp).ok()?;
            Some(out.into_inner())
        }
        ImageFormat::Gif | ImageFormat::Tiff => {
            let mut out = Cursor::new(Vec::new());
            img.write_to(&mut out, target).ok()?;
            Some(out.into_inner())
        }
        _ => None,
    }
}

fn encode_mcp_image_linux(
    path: &Path,
    max_edge: u32,
    max_source_pixels: u64,
    jpeg_quality: f32,
) -> Option<(Vec<u8>, &'static str)> {
    let (src_w, src_h) = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    let pixel_count = u64::from(src_w).checked_mul(u64::from(src_h))?;
    let cap = max_source_pixels.min(MAX_PIXELS as u64);
    if pixel_count == 0 || pixel_count > cap {
        return None;
    }

    let img = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let has_alpha = img.color().has_alpha();

    let resized = if max_edge > 0 && src_w.max(src_h) > max_edge {
        let longest = f64::from(src_w.max(src_h));
        let scale = (f64::from(max_edge) / longest).min(1.0);
        let dst_w = ((f64::from(src_w) * scale).round() as u32).max(1);
        let dst_h = ((f64::from(src_h) * scale).round() as u32).max(1);
        img.resize_exact(dst_w, dst_h, FilterType::Triangle)
    } else {
        img
    };

    if has_alpha {
        let bytes = encode_dynamic_png(&resized)?;
        Some((bytes, "image/png"))
    } else {
        let quality = if jpeg_quality.is_finite() {
            (jpeg_quality.clamp(0.0, 1.0) * 100.0)
                .round()
                .clamp(1.0, 100.0) as u8
        } else {
            DEFAULT_JPEG_QUALITY
        };
        let rgb = flatten_over_black(&resized);
        let bytes = encode_rgb_jpeg(&rgb, quality)?;
        Some((bytes, "image/jpeg"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rgba_png(pixels: &[u8], width: u32, height: u32) -> Vec<u8> {
        encode_rgba_to_png(&RgbaImage {
            width,
            height,
            pixels: pixels.to_vec(),
        })
        .expect("encode sample PNG")
    }

    #[test]
    fn write_image_supports_all_desktop_formats_and_rejects_others() {
        let dir = tempfile::tempdir().unwrap();
        let png = sample_rgba_png(&[255, 0, 0, 255, 0, 255, 0, 255], 2, 1);
        let writer = LinuxImageWriter;

        for ext in ["png", "jpg", "jpeg", "gif", "bmp", "tiff"] {
            let out = dir.path().join("nested").join(format!("sample.{ext}"));
            assert!(writer.write_image(&png, ext, &out), "failed for {ext}");
            let written = std::fs::read(&out).unwrap();
            assert!(!written.is_empty(), "empty output for {ext}");
            assert!(can_decode(&written), "cannot decode written {ext}");
        }

        for unsupported in ["webp", "svg", "heic", "heif", "unknown"] {
            let out = dir.path().join(format!("skip.{unsupported}"));
            assert!(
                !writer.write_image(&png, unsupported, &out),
                "should reject {unsupported}"
            );
            assert!(!out.exists());
        }
    }

    #[test]
    fn transparent_pixels_composite_over_black_for_bmp() {
        let dir = tempfile::tempdir().unwrap();
        // 2x1: left pixel half-transparent white, right pixel fully transparent red.
        let png = sample_rgba_png(&[255, 255, 255, 128, 255, 0, 0, 0], 2, 1);
        let out = dir.path().join("flat.bmp");
        assert!(LinuxImageWriter.write_image(&png, "bmp", &out));

        let decoded = LinuxImageWriter
            .decode_rgba(&std::fs::read(&out).unwrap())
            .unwrap();
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 1);
        // 255 * 128 / 255 == 128, alpha 255
        assert_eq!(&decoded.pixels[0..4], &[128, 128, 128, 255]);
        // Fully transparent -> opaque black
        assert_eq!(&decoded.pixels[4..8], &[0, 0, 0, 255]);
    }

    #[test]
    fn encode_png_preserves_png_and_converts_bmp() {
        let dir = tempfile::tempdir().unwrap();
        let png = sample_rgba_png(&[10, 20, 30, 255], 1, 1);
        assert_eq!(LinuxImageWriter.encode_png(&png).unwrap(), png);

        let bmp_path = dir.path().join("in.bmp");
        assert!(LinuxImageWriter.write_image(&png, "bmp", &bmp_path));
        let bmp_bytes = std::fs::read(&bmp_path).unwrap();
        let reencoded = LinuxImageWriter.encode_png(&bmp_bytes).unwrap();
        assert!(reencoded.starts_with(b"\x89PNG\r\n\x1a\n"));
        let rgba = LinuxImageWriter.decode_rgba(&reencoded).unwrap();
        assert_eq!(rgba.pixels, vec![10, 20, 30, 255]);
    }

    #[test]
    fn encode_mcp_image_respects_alpha_downscale_and_pixel_limit() {
        let dir = tempfile::tempdir().unwrap();

        // Opaque JPEG input -> downscaled JPEG output
        let mut opaque_pixels = Vec::with_capacity(200 * 100 * 4);
        for _ in 0..(200 * 100) {
            opaque_pixels.extend_from_slice(&[64, 128, 192, 255]);
        }
        let opaque_png = sample_rgba_png(&opaque_pixels, 200, 100);
        let jpg_path = dir.path().join("opaque.jpg");
        assert!(LinuxImageWriter.write_image(&opaque_png, "jpg", &jpg_path));

        let (bytes, mime) = LinuxImageWriter
            .encode_mcp_image(&jpg_path, 100, 50_000, 0.8)
            .unwrap();
        assert_eq!(mime, "image/jpeg");
        let decoded = LinuxImageWriter.decode_rgba(&bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (100, 50));

        // Pixel limit rejects oversized image
        assert!(
            LinuxImageWriter
                .encode_mcp_image(&jpg_path, 100, 10_000, 0.8)
                .is_none()
        );

        // Alpha PNG input -> PNG output
        let alpha_path = dir.path().join("alpha.png");
        std::fs::write(&alpha_path, &opaque_png).unwrap();
        let (bytes, mime) = LinuxImageWriter
            .encode_mcp_image(&alpha_path, 50, 50_000, 0.8)
            .unwrap();
        assert_eq!(mime, "image/png");
        let decoded = LinuxImageWriter.decode_rgba(&bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (50, 25));
    }

    #[test]
    fn encode_argb_icon_png_converts_channel_order() {
        // ARGB: alpha=0x80, red=0x11, green=0x22, blue=0x33
        let argb = [0x8011_2233u32];
        let png = encode_argb_icon_png(1, 1, &argb).unwrap();
        let decoded = LinuxImageWriter.decode_rgba(&png).unwrap();
        assert_eq!(decoded.pixels, vec![0x11, 0x22, 0x33, 0x80]);
    }
}
