//! Off-UI-thread media decoding, animated GIF/WebP frame extraction, source icon color
//! extraction, and file metadata / video thumbnail resolution for GTK4 Paste Cards.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use gtk4::gdk;
use gtk4::gdk_pixbuf;
use gtk4::glib;
use gtk4::prelude::*;
use image::AnimationDecoder;
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;

use crate::card_helpers::{SmartImageDisplayStrategy, is_animated_image_path, is_video_file_path};
use crate::color::{ArgbColor, extract_dominant_icon_color_from_bytes};

/// Minimum animation frame duration (`20 ms`) matching Kotlin `SkiaAnimatedImageView` / macOS / Windows.
pub const MIN_ANIMATION_FRAME_MS: u64 = 20;
/// Maximum animated frames decoded per card to bound memory usage.
const MAX_ANIMATED_FRAMES: usize = 120;
/// Maximum total decoded thumbnail bytes retained for a single animated image (16 MiB).
const MAX_ANIMATED_DECODED_BYTES: usize = 16 * 1024 * 1024;
/// Maximum pixel dimension allowed for off-thread decoded card images.
const MAX_DECODE_DIM: u32 = 1024;
/// Maximum inactive entries retained in each media cache.
const MAX_INACTIVE_CACHE: usize = 128;

/// Decoded RGBA image frame ready to upload to a `gdk::MemoryTexture` on the GTK main thread.
#[derive(Clone)]
pub struct DecodedRgbaFrame {
    pub width: i32,
    pub height: i32,
    pub rowstride: usize,
    pub pixels: Vec<u8>,
    pub delay: Duration,
}

/// Decoded static or animated image payload.
pub struct DecodedCardImage {
    pub intrinsic_width: u32,
    pub intrinsic_height: u32,
    pub file_size_bytes: u64,
    pub frames: Vec<DecodedRgbaFrame>,
}

/// Uploaded GPU-ready static or animated image cached on the GTK main thread.
#[derive(Clone)]
pub struct CachedCardImage {
    pub intrinsic_width: u32,
    pub intrinsic_height: u32,
    pub file_size_bytes: u64,
    pub frames: Vec<(gdk::Texture, Duration)>,
}

impl CachedCardImage {
    pub fn first_texture(&self) -> Option<&gdk::Texture> {
        self.frames.first().map(|(t, _)| t)
    }

    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }
}

/// Cached source app icon texture + extracted dominant header color.
#[derive(Clone)]
pub struct CachedSourceIcon {
    pub texture: Option<gdk::Texture>,
    pub dominant_color: Option<ArgbColor>,
}

/// Off-thread decoded source app icon payload.
pub struct DecodedSourceIcon {
    pub frame: Option<DecodedRgbaFrame>,
    pub dominant_color: Option<ArgbColor>,
}

/// Off-thread probed file metadata for File cards (`FilesSidePreviewView.kt`).
#[derive(Debug, Clone)]
pub struct FileCardMeta {
    pub is_dir: bool,
    pub is_single_video: bool,
    pub file_size_bytes: u64,
    pub video_thumb_path: Option<String>,
}

/// Request sent to the background media worker thread.
pub enum MediaRequest {
    CardImage {
        path: String,
        target_w: u32,
        target_h: u32,
        allow_animation: bool,
    },
    SourceIcon {
        path: String,
    },
    FileMeta {
        paste_id: i64,
        primary_path: String,
        file_count: u32,
    },
}

/// Completed result delivered back onto the GTK main thread.
pub enum MediaResult {
    CardImage {
        path: String,
        decoded: Option<DecodedCardImage>,
    },
    SourceIcon {
        path: String,
        decoded: DecodedSourceIcon,
    },
    FileMeta {
        paste_id: i64,
        meta: FileCardMeta,
    },
}

/// Single background thread performing bounded image/icon/file decoding off the GTK thread.
pub struct MediaWorker {
    tx: mpsc::Sender<MediaRequest>,
}

impl MediaWorker {
    pub fn spawn<F>(on_result: F) -> Self
    where
        F: Fn(MediaResult) + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<MediaRequest>();
        std::thread::Builder::new()
            .name("crosspaste-media-worker".into())
            .spawn(move || {
                while let Ok(req) = rx.recv() {
                    let result = match req {
                        MediaRequest::CardImage {
                            path,
                            target_w,
                            target_h,
                            allow_animation,
                        } => {
                            let decoded = decode_card_image(
                                Path::new(&path),
                                target_w,
                                target_h,
                                allow_animation,
                            );
                            MediaResult::CardImage { path, decoded }
                        }
                        MediaRequest::SourceIcon { path } => {
                            let decoded = decode_source_icon(Path::new(&path));
                            MediaResult::SourceIcon { path, decoded }
                        }
                        MediaRequest::FileMeta {
                            paste_id,
                            primary_path,
                            file_count,
                        } => {
                            let meta = probe_file_meta(Path::new(&primary_path), file_count);
                            MediaResult::FileMeta { paste_id, meta }
                        }
                    };
                    on_result(result);
                }
            })
            .expect("failed to spawn CrossPaste media worker thread");
        Self { tx }
    }

    pub fn request(&self, req: MediaRequest) {
        let _ = self.tx.send(req);
    }
}

/// Main-thread media cache storing uploaded textures, extracted colors, and file metadata.
#[derive(Default)]
pub struct MediaCache {
    images: HashMap<String, Option<CachedCardImage>>,
    image_order: VecDeque<String>,
    images_in_flight: HashSet<String>,
    active_image_paths: HashSet<String>,

    source_icons: HashMap<String, CachedSourceIcon>,
    source_icons_in_flight: HashSet<String>,

    file_meta: HashMap<i64, FileCardMeta>,
    file_meta_in_flight: HashSet<i64>,
}

impl MediaCache {
    pub fn set_active_image_paths(&mut self, paths: HashSet<String>) {
        self.active_image_paths = paths;
        self.evict_inactive_images();
    }

    pub fn get_image(&self, path: &str) -> Option<Option<&CachedCardImage>> {
        self.images.get(path).map(|opt| opt.as_ref())
    }

    pub fn mark_image_in_flight(&mut self, path: &str) -> bool {
        if self.images.contains_key(path) {
            return false;
        }
        self.images_in_flight.insert(path.to_owned())
    }

    pub fn insert_decoded_image(&mut self, path: String, decoded: Option<DecodedCardImage>) {
        self.images_in_flight.remove(&path);
        let cached = decoded.map(|img| {
            let frames = img
                .frames
                .into_iter()
                .map(|frame| (frame_to_texture(frame.clone()), frame.delay))
                .collect();
            CachedCardImage {
                intrinsic_width: img.intrinsic_width,
                intrinsic_height: img.intrinsic_height,
                file_size_bytes: img.file_size_bytes,
                frames,
            }
        });
        let is_new = !self.images.contains_key(&path);
        self.images.insert(path.clone(), cached);
        if is_new {
            self.image_order.push_back(path);
        }
        self.evict_inactive_images();
    }

    pub fn get_source_icon(&self, path: &str) -> Option<&CachedSourceIcon> {
        self.source_icons.get(path)
    }

    pub fn mark_source_icon_in_flight(&mut self, path: &str) -> bool {
        if self.source_icons.contains_key(path) {
            return false;
        }
        self.source_icons_in_flight.insert(path.to_owned())
    }

    pub fn insert_decoded_source_icon(&mut self, path: String, decoded: DecodedSourceIcon) {
        self.source_icons_in_flight.remove(&path);
        let texture = decoded.frame.map(frame_to_texture);
        self.source_icons.insert(
            path,
            CachedSourceIcon {
                texture,
                dominant_color: decoded.dominant_color,
            },
        );
    }

    pub fn get_file_meta(&self, paste_id: i64) -> Option<&FileCardMeta> {
        self.file_meta.get(&paste_id)
    }

    pub fn mark_file_meta_in_flight(&mut self, paste_id: i64) -> bool {
        if self.file_meta.contains_key(&paste_id) {
            return false;
        }
        self.file_meta_in_flight.insert(paste_id)
    }

    pub fn insert_file_meta(&mut self, paste_id: i64, meta: FileCardMeta) {
        self.file_meta_in_flight.remove(&paste_id);
        self.file_meta.insert(paste_id, meta);
    }

    fn evict_inactive_images(&mut self) {
        let mut inactive = self
            .images
            .keys()
            .filter(|k| !self.active_image_paths.contains(k.as_str()))
            .count();
        if inactive <= MAX_INACTIVE_CACHE {
            return;
        }
        let mut retained = VecDeque::with_capacity(self.image_order.len());
        while let Some(key) = self.image_order.pop_front() {
            if inactive > MAX_INACTIVE_CACHE && !self.active_image_paths.contains(key.as_str()) {
                if self.images.remove(&key).is_some() {
                    inactive -= 1;
                }
            } else if self.images.contains_key(&key) {
                retained.push_back(key);
            }
        }
        self.image_order = retained;
    }
}

fn frame_to_texture(frame: DecodedRgbaFrame) -> gdk::Texture {
    let bytes = glib::Bytes::from_owned(frame.pixels);
    gdk::MemoryTexture::new(
        frame.width,
        frame.height,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        frame.rowstride,
    )
    .upcast::<gdk::Texture>()
}

fn decode_card_image(
    path: &Path,
    target_w: u32,
    target_h: u32,
    allow_animation: bool,
) -> Option<DecodedCardImage> {
    if !path.is_file() {
        return None;
    }
    let file_size_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);

    // SVG fallback via gdk_pixbuf (which supports librsvg when installed).
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("svg"))
    {
        return decode_via_pixbuf(path, target_w, target_h, file_size_bytes);
    }

    // Animated GIF / WebP support.
    if allow_animation
        && is_animated_image_path(path)
        && let Some(animated) = decode_animated_frames(path, target_w, target_h, file_size_bytes)
    {
        return Some(animated);
    }

    // Static decode with image crate (PNG, JPEG, GIF, BMP, TIFF, WebP).
    if let Ok(reader) = image::ImageReader::open(path).and_then(|r| r.with_guessed_format())
        && let Ok(mut decoder) = reader.into_decoder()
    {
        use image::ImageDecoder;
        let orientation = decoder
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        if let Ok(mut img) = image::DynamicImage::from_decoder(decoder) {
            img.apply_orientation(orientation);
            let intrinsic_width = img.width();
            let intrinsic_height = img.height();
            let (req_w, req_h) = SmartImageDisplayStrategy::default().compute_request_size(
                intrinsic_width as f32,
                intrinsic_height as f32,
                target_w.clamp(64, MAX_DECODE_DIM) as f32,
                target_h.clamp(64, MAX_DECODE_DIM) as f32,
            );
            let resized = if req_w < intrinsic_width || req_h < intrinsic_height {
                img.resize_exact(req_w.max(1), req_h.max(1), FilterType::Triangle)
            } else {
                img
            };
            let rgba = resized.to_rgba8();
            let (w, h) = rgba.dimensions();
            return Some(DecodedCardImage {
                intrinsic_width,
                intrinsic_height,
                file_size_bytes,
                frames: vec![DecodedRgbaFrame {
                    width: w as i32,
                    height: h as i32,
                    rowstride: (w as usize) * 4,
                    pixels: rgba.into_raw(),
                    delay: Duration::from_millis(100),
                }],
            });
        }
    }

    // Fallback to gdk_pixbuf for other system-supported formats.
    decode_via_pixbuf(path, target_w, target_h, file_size_bytes)
}

fn decode_animated_frames(
    path: &Path,
    target_w: u32,
    target_h: u32,
    file_size_bytes: u64,
) -> Option<DecodedCardImage> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);

    match ext.as_str() {
        "gif" => {
            let decoder = GifDecoder::new(reader).ok()?;
            stream_scale_animated_frames(
                decoder.into_frames(),
                target_w,
                target_h,
                file_size_bytes,
                MAX_ANIMATED_DECODED_BYTES,
            )
        }
        "webp" => {
            let decoder = WebPDecoder::new(reader).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            stream_scale_animated_frames(
                decoder.into_frames(),
                target_w,
                target_h,
                file_size_bytes,
                MAX_ANIMATED_DECODED_BYTES,
            )
        }
        _ => None,
    }
}

/// Streams animation frames one at a time, immediately downscaling and dropping each full-size
/// frame before decoding the next, and falls back to static first-frame decoding (`None`) when
/// scaled frames exceed `max_total_bytes` or only a single frame is present.
fn stream_scale_animated_frames<I>(
    iter: I,
    target_w: u32,
    target_h: u32,
    file_size_bytes: u64,
    max_total_bytes: usize,
) -> Option<DecodedCardImage>
where
    I: IntoIterator<Item = image::ImageResult<image::Frame>>,
{
    let mut frames: Vec<DecodedRgbaFrame> = Vec::new();
    let mut intrinsic_dims: Option<(u32, u32)> = None;
    let mut target_dims: Option<(u32, u32)> = None;
    let mut total_bytes = 0usize;

    for frame_res in iter.into_iter().take(MAX_ANIMATED_FRAMES) {
        let Ok(frame) = frame_res else {
            continue;
        };
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay_ms = if denom == 0 {
            100
        } else {
            u64::from(numer) / u64::from(denom)
        };
        let delay = Duration::from_millis(delay_ms.max(MIN_ANIMATION_FRAME_MS));
        let buf = frame.into_buffer();
        let (iw, ih) = *intrinsic_dims.get_or_insert_with(|| (buf.width(), buf.height()));
        let (req_w, req_h) = *target_dims.get_or_insert_with(|| {
            SmartImageDisplayStrategy::default().compute_request_size(
                iw as f32,
                ih as f32,
                target_w.clamp(64, MAX_DECODE_DIM) as f32,
                target_h.clamp(64, MAX_DECODE_DIM) as f32,
            )
        });

        let rgba = if req_w < buf.width() || req_h < buf.height() {
            image::DynamicImage::ImageRgba8(buf)
                .resize_exact(req_w.max(1), req_h.max(1), FilterType::Triangle)
                .to_rgba8()
        } else {
            buf
        };
        let (w, h) = rgba.dimensions();
        let pixels = rgba.into_raw();
        total_bytes = total_bytes.saturating_add(pixels.len());
        if total_bytes > max_total_bytes {
            // Fall back to static first-frame decoding when animation exceeds memory budget.
            return None;
        }
        frames.push(DecodedRgbaFrame {
            width: w as i32,
            height: h as i32,
            rowstride: (w as usize) * 4,
            pixels,
            delay,
        });
    }

    if frames.len() <= 1 {
        return None;
    }

    let (intrinsic_width, intrinsic_height) = intrinsic_dims?;
    Some(DecodedCardImage {
        intrinsic_width,
        intrinsic_height,
        file_size_bytes,
        frames,
    })
}

fn decode_via_pixbuf(
    path: &Path,
    target_w: u32,
    target_h: u32,
    file_size_bytes: u64,
) -> Option<DecodedCardImage> {
    let pixbuf = gdk_pixbuf::Pixbuf::from_file_at_scale(
        path,
        target_w.clamp(64, MAX_DECODE_DIM) as i32,
        target_h.clamp(64, MAX_DECODE_DIM) as i32,
        true,
    )
    .ok()?;
    let width = pixbuf.width();
    let height = pixbuf.height();
    let rowstride = usize::try_from(pixbuf.rowstride()).ok()?;
    let has_alpha = pixbuf.has_alpha();
    let raw = pixbuf.read_pixel_bytes();
    let pixels = if has_alpha {
        tighten_rgba(&raw, width as usize, height as usize, rowstride)
    } else {
        rgb_to_rgba(&raw, width as usize, height as usize, rowstride)
    };
    Some(DecodedCardImage {
        intrinsic_width: width as u32,
        intrinsic_height: height as u32,
        file_size_bytes,
        frames: vec![DecodedRgbaFrame {
            width,
            height,
            rowstride: (width as usize) * 4,
            pixels,
            delay: Duration::from_millis(100),
        }],
    })
}

fn decode_source_icon(path: &Path) -> DecodedSourceIcon {
    let Ok(bytes) = fs::read(path) else {
        return DecodedSourceIcon {
            frame: None,
            dominant_color: None,
        };
    };
    let dominant_color = extract_dominant_icon_color_from_bytes(&bytes);
    let frame = image::load_from_memory(&bytes).ok().map(|img| {
        let resized = img.resize(96, 96, FilterType::Triangle).to_rgba8();
        let (w, h) = resized.dimensions();
        DecodedRgbaFrame {
            width: w as i32,
            height: h as i32,
            rowstride: (w as usize) * 4,
            pixels: resized.into_raw(),
            delay: Duration::ZERO,
        }
    });
    DecodedSourceIcon {
        frame,
        dominant_color,
    }
}

fn probe_file_meta(path: &Path, file_count: u32) -> FileCardMeta {
    let meta = fs::metadata(path).ok();
    let is_dir = meta.as_ref().is_some_and(fs::Metadata::is_dir);
    let file_size_bytes = meta.as_ref().map_or(0, fs::Metadata::len);
    let is_single_video = file_count == 1 && !is_dir && is_video_file_path(path);
    let video_thumb_path = if is_single_video {
        generate_video_thumbnail_if_supported(path)
    } else {
        None
    };
    FileCardMeta {
        is_dir,
        is_single_video,
        file_size_bytes,
        video_thumb_path,
    }
}

/// Best-effort local video thumbnail generation via `ffmpegthumbnailer` or `ffmpeg` (cached in
/// `$XDG_CACHE_HOME/crosspaste/video-thumbs`). Gracefully returns `None` when neither tool is
/// installed, falling back to the file icon + play badge overlay.
fn generate_video_thumbnail_if_supported(video_path: &Path) -> Option<String> {
    let cache_dir = video_thumb_cache_dir();
    let _ = fs::create_dir_all(&cache_dir);
    let key = simple_path_hash(video_path);
    let dest = cache_dir.join(format!("{key:016x}.png"));
    if dest.is_file() {
        return Some(dest.to_string_lossy().into_owned());
    }

    if Command::new("ffmpegthumbnailer")
        .arg("-i")
        .arg(video_path)
        .arg("-o")
        .arg(&dest)
        .arg("-s")
        .arg("320")
        .status()
        .is_ok_and(|s| s.success())
        && dest.is_file()
    {
        return Some(dest.to_string_lossy().into_owned());
    }

    if Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-ss", "00:00:00.5", "-i"])
        .arg(video_path)
        .args(["-frames:v", "1", "-vf", "scale=320:-1"])
        .arg(&dest)
        .status()
        .is_ok_and(|s| s.success())
        && dest.is_file()
    {
        return Some(dest.to_string_lossy().into_owned());
    }

    None
}

fn video_thumb_cache_dir() -> PathBuf {
    if let Some(cache) = std::env::var_os("XDG_CACHE_HOME")
        && !cache.is_empty()
    {
        return PathBuf::from(cache).join("crosspaste").join("video-thumbs");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".cache")
            .join("crosspaste")
            .join("video-thumbs");
    }
    std::env::temp_dir().join("crosspaste-video-thumbs")
}

fn simple_path_hash(path: &Path) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    hash
}

fn tighten_rgba(src: &[u8], width: usize, height: usize, rowstride: usize) -> Vec<u8> {
    let row_bytes = width * 4;
    let mut out = Vec::with_capacity(row_bytes * height);
    for y in 0..height {
        let start = y * rowstride;
        if start + row_bytes <= src.len() {
            out.extend_from_slice(&src[start..start + row_bytes]);
        }
    }
    out
}

fn rgb_to_rgba(src: &[u8], width: usize, height: usize, rowstride: usize) -> Vec<u8> {
    let row_bytes = width * 3;
    let mut out = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        let start = y * rowstride;
        if start + row_bytes <= src.len() {
            for px in src[start..start + row_bytes].as_chunks::<3>().0 {
                out.extend_from_slice(&[px[0], px[1], px[2], 0xFF]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_solid_frame(w: u32, h: u32, delay_ms: u32) -> image::ImageResult<image::Frame> {
        let buf = image::RgbaImage::from_pixel(w, h, image::Rgba([10, 20, 30, 255]));
        Ok(image::Frame::from_parts(
            buf,
            0,
            0,
            image::Delay::from_numer_denom_ms(delay_ms, 1),
        ))
    }

    #[test]
    fn stream_scale_animated_frames_downscales_and_enforces_byte_budget() {
        let frames = vec![
            make_solid_frame(400, 400, 10),
            make_solid_frame(400, 400, 50),
        ];
        let decoded = stream_scale_animated_frames(frames, 100, 100, 1024, 1024 * 1024)
            .expect("should produce downscaled animated frames");
        assert_eq!(decoded.intrinsic_width, 400);
        assert_eq!(decoded.intrinsic_height, 400);
        assert_eq!(decoded.frames.len(), 2);
        assert_eq!(decoded.frames[0].width, 100);
        assert_eq!(decoded.frames[0].height, 100);
        // Enforces 20 ms minimum delay floor.
        assert_eq!(decoded.frames[0].delay, Duration::from_millis(20));
        assert_eq!(decoded.frames[1].delay, Duration::from_millis(50));

        // Exceeding byte budget falls back cleanly to static decode (`None`).
        let over_budget = vec![
            make_solid_frame(200, 200, 40),
            make_solid_frame(200, 200, 40),
        ];
        assert!(stream_scale_animated_frames(over_budget, 100, 100, 1024, 1024).is_none());
    }
}
