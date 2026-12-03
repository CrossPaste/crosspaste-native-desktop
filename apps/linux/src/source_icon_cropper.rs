//! Exact 1:1 port of Kotlin `AppSourceIconAlphaTrim`, `AppSourceIconCropTransformation`,
//! and `AppSourceIconTrimTransformation` (matching macOS `SourceIconCropper.swift` and
//! Windows `SourceIconCropper.cs`) for clipboard card top-right source icons.

/// Pixels whose alpha byte is at or below this value are treated as transparent.
/// Kept low so anti-aliased edge pixels survive the trim.
pub const ALPHA_THRESHOLD_BYTE: u8 = 4;

/// Safety margin kept around the alpha bounding box so subtle shadows or glow pixels
/// at the border of an icon are not clipped.
pub const MARGIN_RATIO: f32 = 0.025;

/// Trim thinner than this ratio of the shorter side is ignored.
pub const MIN_TRIM_RATIO: f32 = 0.02;

/// Typical transparent padding on each side of a desktop icon, used when sizing decode
/// requests so the cropped bitmap retains crisp resolution.
pub const TYPICAL_PADDING_RATIO: f32 = 0.075;

pub const CROP_TOP: f32 = 0.12;
pub const CROP_BOTTOM: f32 = 0.12;
pub const CROP_LEFT: f32 = 0.0;
pub const CROP_RIGHT: f32 = 0.12;

/// Over-request 2x of the post-trim target for pure alpha-trim icons (`AppSourceIconTrimTransformation`).
pub const TRIM_OVERSAMPLE_FACTOR: f32 = 2.0;

/// Pixel-space rectangle inside a raster image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Over-requested decode size for `SideAppSourceIcon`
/// (`AppSourceIconCropTransformation.requestSize`).
pub fn side_card_request_size(size_px: u32) -> u32 {
    if size_px == 0 {
        return 1;
    }
    let trim_factor = 1.0 - 2.0 * TYPICAL_PADDING_RATIO;
    let crop_factor = 1.0 - CROP_TOP - CROP_BOTTOM;
    ((size_px as f32) / (trim_factor * crop_factor))
        .round()
        .max(1.0) as u32
}

/// Over-requested decode size for `AppSourceIcon`
/// (`AppSourceIconTrimTransformation.requestSize`).
pub fn trim_request_size(size_px: u32) -> u32 {
    if size_px == 0 {
        return 1;
    }
    let trim_factor = 1.0 - 2.0 * TYPICAL_PADDING_RATIO;
    ((size_px as f32) * TRIM_OVERSAMPLE_FACTOR / trim_factor)
        .round()
        .max(1.0) as u32
}

/// Computes the rendered logical size `(width, height)` for a side-card source icon inside
/// `title_height` while capping horizontal width at `max_width` so wide/panoramic icons
/// cannot crowd out the card title and relative time.
///
/// Square icons (`aspect_ratio ≈ 1.158` after crop) fit well under `max_width` and fill the
/// full `title_height` flush against the trailing edge.
pub fn side_card_display_size(
    image_width: f64,
    image_height: f64,
    title_height: f64,
    max_width: f64,
) -> (f64, f64) {
    let clamped_max_width = max_width.max(1.0);
    let clamped_height = title_height.max(1.0);
    if !image_width.is_finite()
        || !image_height.is_finite()
        || image_width <= 0.0
        || image_height <= 0.0
    {
        return (clamped_height.min(clamped_max_width), clamped_height);
    }

    let natural_width = clamped_height * (image_width / image_height);
    if natural_width <= clamped_max_width {
        (natural_width, clamped_height)
    } else {
        let scaled_height = clamped_max_width * (image_height / image_width);
        (clamped_max_width, scaled_height)
    }
}

/// Detects uniform symmetric transparent padding around an icon's opaque pixels.
///
/// Expects tightly packed 4-byte-per-pixel RGBA8888 (top-down row order, alpha at byte offset 3).
pub fn detect_symmetric_trim(rgba_pixels: &[u8], width: u32, height: u32) -> u32 {
    let w = width as usize;
    let h = height as usize;
    let Some(expected_len) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return 0;
    };
    if w == 0 || h == 0 || rgba_pixels.len() < expected_len {
        return 0;
    }

    let Some(bounds) = find_content_bounds(rgba_pixels, w, h) else {
        return 0;
    };

    let min_padding = bounds
        .left
        .min(bounds.top)
        .min(w - 1 - bounds.right)
        .min(h - 1 - bounds.bottom) as u32;
    resolve_trim(min_padding, width.min(height))
}

/// Computes the crop rectangle for `AppSourceIconTrimTransformation`, or `None` when no trim applies.
pub fn trim_crop_rect(width: u32, height: u32, trim: u32) -> Option<PixelRect> {
    if width < 4 || height < 4 || trim == 0 {
        return None;
    }
    let trimmed_width = width.checked_sub(trim.checked_mul(2)?)?;
    let trimmed_height = height.checked_sub(trim.checked_mul(2)?)?;
    if trimmed_width == 0 || trimmed_height == 0 {
        return None;
    }
    Some(PixelRect {
        x: trim,
        y: trim,
        width: trimmed_width,
        height: trimmed_height,
    })
}

/// Computes the side-card bleed-crop rectangle after applying symmetric alpha trim:
/// crops top 12%, bottom 12%, left 0%, right 12%.
pub fn side_card_crop_rect(width: u32, height: u32, trim: u32) -> Option<PixelRect> {
    if width < 4 || height < 4 {
        return None;
    }
    let trimmed_width = width.checked_sub(trim.checked_mul(2)?)?;
    let trimmed_height = height.checked_sub(trim.checked_mul(2)?)?;
    if trimmed_width == 0 || trimmed_height == 0 {
        return None;
    }

    let left = trim + ((trimmed_width as f32) * CROP_LEFT).round() as u32;
    let top = trim + ((trimmed_height as f32) * CROP_TOP).round() as u32;
    let right =
        (trim + trimmed_width).saturating_sub(((trimmed_width as f32) * CROP_RIGHT).round() as u32);
    let bottom = (trim + trimmed_height)
        .saturating_sub(((trimmed_height as f32) * CROP_BOTTOM).round() as u32);

    let out_width = right.saturating_sub(left).max(1);
    let out_height = bottom.saturating_sub(top).max(1);
    Some(PixelRect {
        x: left,
        y: top,
        width: out_width,
        height: out_height,
    })
}

/// Extracts the sub-rectangle `crop_rect` from a tightly packed 4-byte-per-pixel top-down
/// RGBA8888 pixel buffer.
pub fn crop_rgba_pixels(
    rgba_pixels: &[u8],
    width: u32,
    height: u32,
    crop_rect: PixelRect,
) -> Vec<u8> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let w = width as usize;
    let h = height as usize;
    let x = (crop_rect.x as usize).min(w.saturating_sub(1));
    let y = (crop_rect.y as usize).min(h.saturating_sub(1));
    let out_w = (crop_rect.width as usize).clamp(1, (w - x).max(1));
    let out_h = (crop_rect.height as usize).clamp(1, (h - y).max(1));

    let src_row_stride = w * 4;
    let dst_row_stride = out_w * 4;
    let mut output = vec![0u8; dst_row_stride * out_h];

    for row in 0..out_h {
        let src_offset = (y + row) * src_row_stride + x * 4;
        let dst_offset = row * dst_row_stride;
        if src_offset + dst_row_stride <= rgba_pixels.len() {
            output[dst_offset..dst_offset + dst_row_stride]
                .copy_from_slice(&rgba_pixels[src_offset..src_offset + dst_row_stride]);
        }
    }

    output
}

/// Applies symmetric alpha trim followed by the side-card 12% top/bottom/right bleed crop
/// (`AppSourceIconCropTransformation.transform`) to tightly packed RGBA8888 pixels.
pub fn crop_for_side_card(rgba_pixels: &[u8], width: u32, height: u32) -> (Vec<u8>, u32, u32) {
    let trim = detect_symmetric_trim(rgba_pixels, width, height);
    if let Some(rect) = side_card_crop_rect(width, height, trim) {
        let cropped = crop_rgba_pixels(rgba_pixels, width, height, rect);
        (cropped, rect.width, rect.height)
    } else {
        (rgba_pixels.to_vec(), width, height)
    }
}

/// Converts tightly packed straight-alpha RGBA8888 pixels into native-endian premultiplied
/// `CAIRO_FORMAT_ARGB32` bytes using `dst_stride`.
pub fn rgba_to_cairo_argb32(
    rgba_pixels: &[u8],
    width: u32,
    height: u32,
    dst_stride: usize,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut out = vec![0u8; dst_stride * h];
    for y in 0..h {
        let src_row = y * w * 4;
        let dst_row = y * dst_stride;
        for x in 0..w {
            let s = src_row + x * 4;
            if s + 3 >= rgba_pixels.len() {
                break;
            }
            let r = u16::from(rgba_pixels[s]);
            let g = u16::from(rgba_pixels[s + 1]);
            let b = u16::from(rgba_pixels[s + 2]);
            let a = u16::from(rgba_pixels[s + 3]);

            let (pr, pg, pb) = if a == 255 {
                (r as u8, g as u8, b as u8)
            } else if a == 0 {
                (0, 0, 0)
            } else {
                (
                    ((r * a + 127) / 255) as u8,
                    ((g * a + 127) / 255) as u8,
                    ((b * a + 127) / 255) as u8,
                )
            };

            let px: u32 = (u32::from(a as u8) << 24)
                | (u32::from(pr) << 16)
                | (u32::from(pg) << 8)
                | u32::from(pb);
            let d = dst_row + x * 4;
            out[d..d + 4].copy_from_slice(&px.to_ne_bytes());
        }
    }
    out
}

#[derive(Debug, Clone, Copy)]
struct ContentBounds {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

fn find_content_bounds(pixels: &[u8], width: usize, height: usize) -> Option<ContentBounds> {
    let mut top = 0;
    while top < height && is_row_transparent(pixels, width, top) {
        top += 1;
    }
    if top == height {
        return None;
    }

    let mut bottom = height - 1;
    while bottom > top && is_row_transparent(pixels, width, bottom) {
        bottom -= 1;
    }

    let mut left = 0;
    while left < width && is_column_transparent(pixels, width, left, top, bottom) {
        left += 1;
    }

    let mut right = width - 1;
    while right > left && is_column_transparent(pixels, width, right, top, bottom) {
        right -= 1;
    }

    Some(ContentBounds {
        left,
        top,
        right,
        bottom,
    })
}

fn is_row_transparent(pixels: &[u8], width: usize, y: usize) -> bool {
    let mut offset = y * width * 4 + 3;
    for _ in 0..width {
        if pixels[offset] > ALPHA_THRESHOLD_BYTE {
            return false;
        }
        offset += 4;
    }
    true
}

fn is_column_transparent(
    pixels: &[u8],
    width: usize,
    x: usize,
    y_start: usize,
    y_end: usize,
) -> bool {
    let row_stride = width * 4;
    let mut offset = (y_start * width + x) * 4 + 3;
    for _ in y_start..=y_end {
        if pixels[offset] > ALPHA_THRESHOLD_BYTE {
            return false;
        }
        offset += row_stride;
    }
    true
}

fn resolve_trim(min_padding: u32, short_side: u32) -> u32 {
    let margin_px = ((short_side as f32) * MARGIN_RATIO).round() as u32;
    let min_trim_px = (((short_side as f32) * MIN_TRIM_RATIO).round() as u32).max(1);
    let applied_trim = min_padding.saturating_sub(margin_px);
    if applied_trim < min_trim_px {
        0
    } else {
        applied_trim
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_padded_rgba(
        width: u32,
        height: u32,
        pad_l: u32,
        pad_t: u32,
        pad_r: u32,
        pad_b: u32,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; (width * height * 4) as usize];
        let x_end = width.saturating_sub(pad_r);
        let y_end = height.saturating_sub(pad_b);
        for y in pad_t..y_end {
            for x in pad_l..x_end {
                let offset = ((y * width + x) * 4) as usize;
                buf[offset] = 40;
                buf[offset + 1] = 120;
                buf[offset + 2] = 220;
                buf[offset + 3] = 255;
            }
        }
        buf
    }

    #[test]
    fn request_sizes_match_kotlin_and_macos_windows_formulas() {
        // Default 60px card title height @ 1x and 2x: 60 / (0.85 * 0.76) = 92.879 -> 93
        assert_eq!(side_card_request_size(60), 93);
        assert_eq!(side_card_request_size(120), 186);
        assert_eq!(side_card_request_size(0), 1);

        // Trim oversample: 24 * 2 / 0.85 = 56.47 -> 56
        assert_eq!(trim_request_size(24), 56);
        assert_eq!(trim_request_size(0), 1);
    }

    #[test]
    fn symmetric_trim_strips_uniform_padding_and_keeps_safety_margin() {
        // 100x100 icon with 10px transparent padding on all sides:
        // margin = round(100 * 0.025) = 3 (2.5 rounds away from zero to 3)
        // min_trim = max(round(100 * 0.02), 1) = 2
        // applied_trim = 10 - 3 = 7
        let pixels = make_padded_rgba(100, 100, 10, 10, 10, 10);
        assert_eq!(detect_symmetric_trim(&pixels, 100, 100), 7);

        // Asymmetric padding uses minimum edge padding across all 4 sides:
        // min_padding = min(14, 12, 8, 15) = 8 -> applied = 8 - 3 = 5
        let asym = make_padded_rgba(100, 100, 14, 12, 8, 15);
        assert_eq!(detect_symmetric_trim(&asym, 100, 100), 5);

        // Tiny padding below margin + min_trim returns 0.
        let tiny = make_padded_rgba(100, 100, 4, 4, 4, 4);
        assert_eq!(detect_symmetric_trim(&tiny, 100, 100), 0);

        // Fully transparent image returns 0 without panicking.
        let empty = vec![0u8; 100 * 100 * 4];
        assert_eq!(detect_symmetric_trim(&empty, 100, 100), 0);
    }

    #[test]
    fn alpha_threshold_ignores_faint_transparent_noise() {
        let mut pixels = make_padded_rgba(100, 100, 12, 12, 12, 12);
        // Set corner pixel to alpha = 4 (at threshold, still transparent)
        pixels[3] = ALPHA_THRESHOLD_BYTE;
        assert_eq!(detect_symmetric_trim(&pixels, 100, 100), 9);

        // Alpha = 5 (above threshold) anchors content at (0, 0), making min_padding = 0.
        pixels[3] = ALPHA_THRESHOLD_BYTE + 1;
        assert_eq!(detect_symmetric_trim(&pixels, 100, 100), 0);
    }

    #[test]
    fn side_card_crop_applies_12_percent_top_bottom_right_and_zero_left() {
        // Full-bleed 100x100 opaque icon -> trim = 0
        // left = 0, top = 12, right = 88, bottom = 88 -> 88x76
        let rect = side_card_crop_rect(100, 100, 0).expect("valid crop rect");
        assert_eq!(
            rect,
            PixelRect {
                x: 0,
                y: 12,
                width: 88,
                height: 76,
            }
        );

        // With symmetric trim = 7 on 100x100 -> trimmed = 86x86
        // round(86 * 0.12) = round(10.32) = 10
        // left = 7, top = 17, right = 93 - 10 = 83, bottom = 93 - 10 = 83 -> 76x66
        let trimmed_rect = side_card_crop_rect(100, 100, 7).expect("valid trimmed crop rect");
        assert_eq!(
            trimmed_rect,
            PixelRect {
                x: 7,
                y: 17,
                width: 76,
                height: 66,
            }
        );

        // Sub-4px images skip cropping cleanly.
        assert_eq!(side_card_crop_rect(3, 3, 0), None);
    }

    #[test]
    fn crop_for_side_card_extracts_exact_pixels() {
        let width = 100u32;
        let height = 100u32;
        // Encode coordinate markers into R/G channels on a full-bleed opaque 100x100 image.
        let mut pixels = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let off = ((y * width + x) * 4) as usize;
                pixels[off] = x as u8;
                pixels[off + 1] = y as u8;
                pixels[off + 2] = 99;
                pixels[off + 3] = 255;
            }
        }

        let (cropped, out_w, out_h) = crop_for_side_card(&pixels, width, height);
        assert_eq!((out_w, out_h), (88, 76));
        assert_eq!(cropped.len(), (88 * 76 * 4) as usize);
        // Top-left cropped pixel corresponds to source (0, 12).
        assert_eq!(&cropped[0..4], &[0, 12, 99, 255]);
        // Bottom-right cropped pixel corresponds to source (87, 87).
        let last = ((75 * 88 + 87) * 4) as usize;
        assert_eq!(&cropped[last..last + 4], &[87, 87, 99, 255]);
    }

    #[test]
    fn display_size_fills_title_height_for_square_and_caps_panoramic_icons() {
        let max_w = 252.0 * 0.45; // 113.4

        // Standard cropped square icon (88x76, aspect ~1.158) fills full 60px title height.
        let (w, h) = side_card_display_size(88.0, 76.0, 60.0, max_w);
        assert!((h - 60.0).abs() < 1e-6);
        assert!((w - 60.0 * (88.0 / 76.0)).abs() < 1e-6);
        assert!(w < max_w);

        // Wide/panoramic icon (300x50, natural width 360 > 113.4) caps width at max_w and scales height.
        let (pw, ph) = side_card_display_size(300.0, 50.0, 60.0, max_w);
        assert!((pw - max_w).abs() < 1e-6);
        assert!((ph - max_w * (50.0 / 300.0)).abs() < 1e-6);
        assert!(ph < 60.0);
    }

    #[test]
    fn rgba_to_cairo_argb32_premultiplies_and_respects_stride() {
        // 2x1 pixels: opaque red + 50% translucent blue
        let rgba = [255, 0, 0, 255, 0, 100, 200, 128];
        let stride = 12; // 8 bytes pixel data + 4 bytes padding
        let argb = rgba_to_cairo_argb32(&rgba, 2, 1, stride);
        assert_eq!(argb.len(), 12);

        let p0 = u32::from_ne_bytes(argb[0..4].try_into().unwrap());
        assert_eq!(p0, 0xFFFF_0000);

        let p1 = u32::from_ne_bytes(argb[4..8].try_into().unwrap());
        let expected_g = ((100u16 * 128 + 127) / 255) as u32;
        let expected_b = ((200u16 * 128 + 127) / 255) as u32;
        assert_eq!(p1, (0x80 << 24) | (expected_g << 8) | expected_b);

        // Trailing stride padding stays zeroed.
        assert_eq!(&argb[8..12], &[0, 0, 0, 0]);
    }
}
