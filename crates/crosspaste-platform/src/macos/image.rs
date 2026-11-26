//! Image decoding and encoding through Apple's ImageIO framework (`CGImageSource`,
//! `CGImageDestination`).
//!
//! The formats follow the JDK's ImageIO writers that Kotlin's `DesktopImageHandler` uses: PNG,
//! JPEG, GIF, BMP, and TIFF (WebP is encoded by the capture layer from
//! [`ImageWriter::decode_rgba`]). JPEG and BMP have no alpha, so, as Kotlin
//! redraws such an image on an opaque RGB image, transparent pixels are composited over black.
//! HEIC, HEIF, and SVG are not written, as in Kotlin (see `docs/rewrite/after-migration.md`).
//! The image is decoded at its pixel size; AWT scales a TIFF by its resolution, which this does
//! not (see `docs/rewrite/divergences/capture.md`).

use std::ffi::c_void;
use std::path::Path;

use objc2_core_foundation::{
    CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFURL, CFURLPathStyle,
    CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGInterpolationQuality,
};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality,
    kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
};
use tracing::warn;

use crate::image::{ImageWriter, RgbaImage};

/// Decodes the first image of `data`.
pub fn decode(data: &[u8]) -> Option<CFRetained<CGImage>> {
    let data = CFData::from_bytes(data);
    // SAFETY: no options dictionary is passed.
    unsafe {
        let source = CGImageSource::with_data(&data, None)?;
        if source.count() == 0 {
            return None;
        }
        source.image_at_index(0, None)
    }
}

/// The pixel width and height of the first image of `data`.
pub fn image_size(data: &[u8]) -> Option<(usize, usize)> {
    objc2::rc::autoreleasepool(|_| {
        let image = decode(data)?;
        Some((CGImage::width(Some(&image)), CGImage::height(Some(&image))))
    })
}

/// The uniform type identifier ImageIO writes for a file extension, or `None` for the formats
/// Kotlin's ImageIO does not write (HEIC, HEIF, SVG) and WebP.
fn type_identifier(format: &str) -> Option<&'static str> {
    Some(match format {
        "png" => "public.png",
        "jpg" | "jpeg" => "public.jpeg",
        "gif" => "com.compuserve.gif",
        "bmp" => "com.microsoft.bmp",
        "tiff" => "public.tiff",
        _ => return None,
    })
}

fn has_alpha(format: &str) -> bool {
    !matches!(format, "jpg" | "jpeg" | "bmp")
}

fn rect(width: usize, height: usize) -> CGRect {
    CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width as f64, height as f64),
    )
}

/// The most pixels [`draw`] allocates a bitmap for (16384 x 16384, 1 GiB of RGBA); a larger
/// image is not drawn.
const MAX_PIXELS: usize = 16384 * 16384;

/// An 8-bit RGBA bitmap of `image`'s size, drawn over opaque black when `opaque`, and its
/// pixels (premultiplied when not opaque).
fn draw(image: &CGImage, opaque: bool) -> Option<(CFRetained<CGContext>, Vec<u8>)> {
    let width = CGImage::width(Some(image));
    let height = CGImage::height(Some(image));
    let pixel_count = width.checked_mul(height)?;
    if pixel_count > MAX_PIXELS {
        return None;
    }
    // An allocation failure aborts the process, so it is tried first.
    let len = pixel_count.checked_mul(4)?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, 0u8);
    let alpha = if opaque {
        CGImageAlphaInfo::NoneSkipLast
    } else {
        CGImageAlphaInfo::PremultipliedLast
    };
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: `pixels` holds `height` rows of `width * 4` bytes and outlives the context, which
    // is only used inside this function and by the caller while `pixels` is alive.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            alpha.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }?;
    if opaque {
        CGContext::set_rgb_fill_color(Some(&context), 0.0, 0.0, 0.0, 1.0);
        CGContext::fill_rect(Some(&context), rect(width, height));
    }
    CGContext::draw_image(Some(&context), rect(width, height), Some(image));
    Some((context, pixels))
}

fn rgba(image: &CGImage) -> Option<RgbaImage> {
    let (_context, mut pixels) = draw(image, false)?;
    unpremultiply(&mut pixels);
    Some(RgbaImage {
        width: u32::try_from(CGImage::width(Some(image))).ok()?,
        height: u32::try_from(CGImage::height(Some(image))).ok()?,
        pixels,
    })
}

fn encode(image: &CGImage, format: &str) -> Option<Vec<u8>> {
    let identifier = type_identifier(format)?;
    let flattened;
    let image = if has_alpha(format) {
        image
    } else {
        let (context, _pixels) = draw(image, true)?;
        flattened = CGBitmapContextCreateImage(Some(&context))?;
        &flattened
    };
    let output = CFMutableData::new(None, 0)?;
    // SAFETY: no options or properties dictionaries are passed.
    unsafe {
        let destination = CGImageDestination::with_data(
            &output,
            &CFString::from_static_str(identifier),
            1,
            None,
        )?;
        destination.add_image(image, None);
        if !destination.finalize() {
            return None;
        }
    }
    Some(output.to_vec())
}

/// Straight alpha from premultiplied RGBA, in place.
fn unpremultiply(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha == 0 || alpha == 255 {
            continue;
        }
        for channel in &mut pixel[..3] {
            *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
        }
    }
}

/// The macOS [`ImageWriter`].
#[derive(Debug, Default, Clone, Copy)]
pub struct MacosImageWriter;

impl ImageWriter for MacosImageWriter {
    fn decode_rgba(&self, data: &[u8]) -> Option<RgbaImage> {
        objc2::rc::autoreleasepool(|_| rgba(&*decode(data)?))
    }

    fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>> {
        objc2::rc::autoreleasepool(|_| {
            let image = decode(data)?;
            if data.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Some(data.to_vec());
            }
            encode(&image, "png")
        })
    }

    fn encode_rgba_png(&self, image: &RgbaImage) -> Option<Vec<u8>> {
        objc2::rc::autoreleasepool(|_| {
            let width = usize::try_from(image.width).ok()?;
            let height = usize::try_from(image.height).ok()?;
            let pixel_count = width.checked_mul(height)?;
            if pixel_count == 0 || pixel_count > MAX_PIXELS || image.pixels.len() != pixel_count * 4
            {
                return None;
            }
            let mut premultiplied = Vec::new();
            premultiplied.try_reserve_exact(image.pixels.len()).ok()?;
            for px in image.pixels.as_chunks::<4>().0 {
                let a = u32::from(px[3]);
                premultiplied.push(((u32::from(px[0]) * a + 127) / 255) as u8);
                premultiplied.push(((u32::from(px[1]) * a + 127) / 255) as u8);
                premultiplied.push(((u32::from(px[2]) * a + 127) / 255) as u8);
                premultiplied.push(px[3]);
            }
            let space = CGColorSpace::new_device_rgb()?;
            // SAFETY: `premultiplied` holds `height` rows of `width * 4` bytes and outlives
            // `context`.
            let context = unsafe {
                CGBitmapContextCreate(
                    premultiplied.as_mut_ptr().cast::<c_void>(),
                    width,
                    height,
                    8,
                    width * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
                )
            }?;
            let cg_image = CGBitmapContextCreateImage(Some(&context))?;
            encode(&cg_image, "png")
        })
    }

    fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool {
        let encoded =
            objc2::rc::autoreleasepool(|_| decode(data).and_then(|image| encode(&image, format)));
        let Some(encoded) = encoded else {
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

    fn encode_mcp_image(
        &self,
        path: &Path,
        max_edge: u32,
        max_source_pixels: u64,
        jpeg_quality: f32,
    ) -> Option<(Vec<u8>, &'static str)> {
        objc2::rc::autoreleasepool(|_| {
            encode_mcp_image_macos(path, max_edge, max_source_pixels, jpeg_quality)
        })
    }
}

fn cg_image_has_alpha(image: &CGImage) -> bool {
    !matches!(
        CGImage::alpha_info(Some(image)),
        CGImageAlphaInfo::None | CGImageAlphaInfo::NoneSkipLast | CGImageAlphaInfo::NoneSkipFirst
    )
}

fn cf_number_u64(dict: &CFDictionary, key: &CFString) -> Option<u64> {
    let key_ptr: *const c_void = std::ptr::from_ref(key).cast();
    // SAFETY: `dict` is a valid CFDictionary and `key` is a valid CFString.
    let val_ptr = unsafe { dict.value(key_ptr) };
    if val_ptr.is_null() {
        return None;
    }
    // SAFETY: ImageIO pixel width/height values are CFNumber instances.
    let num: &CFNumber = unsafe { &*val_ptr.cast::<CFNumber>() };
    num.as_i64().and_then(|v| u64::try_from(v).ok())
}

fn downscale_cg_image(image: &CGImage, max_edge: u32, opaque: bool) -> Option<CFRetained<CGImage>> {
    let src_w = CGImage::width(Some(image));
    let src_h = CGImage::height(Some(image));
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let longest = src_w.max(src_h) as f64;
    let scale = (f64::from(max_edge) / longest).min(1.0);
    let dst_w = ((src_w as f64 * scale).round() as usize).max(1);
    let dst_h = ((src_h as f64 * scale).round() as usize).max(1);
    let pixel_count = dst_w.checked_mul(dst_h)?;
    if pixel_count > MAX_PIXELS {
        return None;
    }
    let len = pixel_count.checked_mul(4)?;
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, 0u8);
    let alpha = if opaque {
        CGImageAlphaInfo::NoneSkipLast
    } else {
        CGImageAlphaInfo::PremultipliedLast
    };
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: `pixels` holds `dst_h` rows of `dst_w * 4` bytes and outlives `context`.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            dst_w,
            dst_h,
            8,
            dst_w * 4,
            Some(&space),
            alpha.0 | CGImageByteOrderInfo::Order32Big.0,
        )
    }?;
    CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::Medium);
    if opaque {
        CGContext::set_rgb_fill_color(Some(&context), 0.0, 0.0, 0.0, 1.0);
        CGContext::fill_rect(Some(&context), rect(dst_w, dst_h));
    }
    CGContext::draw_image(Some(&context), rect(dst_w, dst_h), Some(image));
    CGBitmapContextCreateImage(Some(&context))
}

fn encode_mcp_image_macos(
    path: &Path,
    max_edge: u32,
    max_source_pixels: u64,
    jpeg_quality: f32,
) -> Option<(Vec<u8>, &'static str)> {
    let path_str = path.to_str()?;
    let cf_path = CFString::from_str(path_str);
    let url = CFURL::with_file_system_path(
        None,
        Some(&cf_path),
        CFURLPathStyle::CFURLPOSIXPathStyle,
        false,
    )?;
    // SAFETY: URL is valid; no options dictionary is passed.
    let source = unsafe { CGImageSource::with_url(&url, None)? };
    // SAFETY: source is valid.
    if unsafe { source.count() } == 0 {
        return None;
    }
    // Check pixel dimensions from the header BEFORE decoding pixels (decompression-bomb guard).
    // SAFETY: source is valid; no options dictionary is passed.
    let props = unsafe { source.properties_at_index(0, None)? };
    // SAFETY: `kCGImagePropertyPixelWidth` / `Height` are static ImageIO CFStrings.
    let (width, height) = unsafe {
        (
            cf_number_u64(&props, kCGImagePropertyPixelWidth)?,
            cf_number_u64(&props, kCGImagePropertyPixelHeight)?,
        )
    };
    if width == 0 || height == 0 || width.saturating_mul(height) > max_source_pixels {
        return None;
    }
    // SAFETY: source is valid; header dimensions are within limit.
    let image = unsafe { source.image_at_index(0, None)? };
    let has_alpha = cg_image_has_alpha(&image);
    let scaled = downscale_cg_image(&image, max_edge, !has_alpha)?;

    let output = CFMutableData::new(None, 0)?;
    let (uti, mime) = if has_alpha {
        ("public.png", "image/png")
    } else {
        ("public.jpeg", "image/jpeg")
    };
    // SAFETY: destination and options are valid CoreFoundation objects.
    unsafe {
        let destination =
            CGImageDestination::with_data(&output, &CFString::from_static_str(uti), 1, None)?;
        if has_alpha {
            destination.add_image(&scaled, None);
        } else {
            let quality_num = CFNumber::new_f32(jpeg_quality);
            let opts = CFDictionary::from_slices(
                &[kCGImageDestinationLossyCompressionQuality],
                &[&*quality_num],
            );
            destination.add_image(&scaled, Some(opts.as_opaque()));
        }
        if !destination.finalize() {
            return None;
        }
    }
    Some((output.to_vec(), mime))
}

#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    /// A 2x1 image, an opaque red pixel and a fully transparent one, encoded as `format`.
    pub fn sample(format: &str) -> Vec<u8> {
        let space = CGColorSpace::new_device_rgb().unwrap();
        let mut raw = [255u8, 0, 0, 255, 0, 0, 0, 0];
        // SAFETY: `raw` is one row of two RGBA pixels and outlives the context.
        let context = unsafe {
            CGBitmapContextCreate(
                raw.as_mut_ptr().cast(),
                2,
                1,
                8,
                8,
                Some(&space),
                CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0,
            )
        }
        .unwrap();
        let image = CGBitmapContextCreateImage(Some(&context)).unwrap();
        encode(&image, format).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png() -> Vec<u8> {
        tests_support::sample("png")
    }

    fn written(format: &str) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join(format!("x.{format}"));
        assert!(
            MacosImageWriter.write_image(&sample_png(), format, &path),
            "{format}"
        );
        std::fs::read(path).unwrap()
    }

    #[test]
    fn writes_each_format_kotlin_writes() {
        assert_eq!(&written("png")[..4], b"\x89PNG");
        assert_eq!(&written("jpg")[..3], b"\xFF\xD8\xFF");
        assert_eq!(&written("jpeg")[..3], b"\xFF\xD8\xFF");
        assert_eq!(&written("gif")[..4], b"GIF8");
        assert_eq!(&written("bmp")[..2], b"BM");
        assert_eq!(&written("tiff")[..2], b"MM");
        let dir = tempfile::tempdir().unwrap();
        assert!(!MacosImageWriter.write_image(&sample_png(), "webp", &dir.path().join("x")));
        let rgba = MacosImageWriter.decode_rgba(&sample_png()).unwrap();
        assert_eq!((rgba.width, rgba.height), (2, 1));
        assert_eq!(rgba.pixels, [255, 0, 0, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn heic_svg_and_undecodable_data_are_not_written() {
        let dir = tempfile::tempdir().unwrap();
        for format in ["heic", "heif", "svg", "txt"] {
            assert!(!MacosImageWriter.write_image(&sample_png(), format, &dir.path().join("x")));
        }
        assert!(!MacosImageWriter.write_image(&[1, 2, 3], "png", &dir.path().join("y")));
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    }

    #[test]
    fn formats_without_alpha_composite_over_black() {
        let image = decode(&written("bmp")).unwrap();
        let (_context, pixels) = draw(&image, false).unwrap();
        assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
        assert_eq!(&pixels[4..8], &[0, 0, 0, 255]);
        let image = decode(&written("png")).unwrap();
        let (_context, pixels) = draw(&image, false).unwrap();
        assert_eq!(pixels[7], 0, "PNG keeps the transparent pixel");
    }

    #[test]
    fn unpremultiplies() {
        let mut pixels = [64, 32, 0, 128, 10, 10, 10, 0, 1, 2, 3, 255];
        unpremultiply(&mut pixels);
        assert_eq!(pixels, [128, 64, 0, 128, 10, 10, 10, 0, 1, 2, 3, 255]);
    }

    #[test]
    fn encodes_supported_formats_to_png_and_rejects_corrupt_data() {
        let png = sample_png();
        assert_eq!(
            MacosImageWriter.encode_png(&png).as_deref(),
            Some(png.as_slice())
        );

        for format in ["jpeg", "gif", "bmp", "tiff"] {
            let encoded = MacosImageWriter.encode_png(&written(format)).expect(format);
            assert_eq!(&encoded[..4], b"\x89PNG", "{format}");
            assert_eq!(image_size(&encoded), Some((2, 1)), "{format}");
        }

        assert_eq!(MacosImageWriter.encode_png(b"not an image"), None);
        assert_eq!(
            MacosImageWriter.encode_png(b"\x89PNG\r\n\x1a\ncorrupt"),
            None
        );
    }
}
