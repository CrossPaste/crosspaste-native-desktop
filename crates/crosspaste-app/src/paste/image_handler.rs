//! Port of Kotlin `DesktopImageHandler.writeImage`: a copied image written in the format of its
//! file extension. The platform's codecs write the common formats; WebP, Kotlin's one special
//! writer (`WebpImageWriter`), is encoded here with libwebp from the decoded pixels, as Kotlin
//! configures it: lossy at the default quality, compressed alpha, and sharp YUV conversion.
//! Kotlin's image bytes come from the JDK's encoders, so neither matches them byte for byte.

use std::path::Path;
use std::sync::Arc;

use crosspaste_platform::image::{ImageWriter, RgbaImage};
use tracing::warn;

pub struct DesktopImageHandler {
    writer: Arc<dyn ImageWriter>,
}

impl DesktopImageHandler {
    pub fn new(writer: Arc<dyn ImageWriter>) -> Self {
        Self { writer }
    }

    /// Writes `data` to `path` as `format` (a file extension, any case). `false` when the image
    /// cannot be decoded or written, or the format is not one Kotlin writes.
    pub fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool {
        let format = format.to_ascii_lowercase();
        if format != "webp" {
            return self.writer.write_image(data, &format, path);
        }
        let Some(webp) = self.writer.decode_rgba(data).as_ref().and_then(encode_webp) else {
            return false;
        };
        if let Some(parent) = path.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            warn!("Failed to create {}: {e}", parent.display());
            return false;
        }
        match std::fs::write(path, webp) {
            Ok(()) => true,
            Err(e) => {
                warn!("Failed to write image to webp {}: {e}", path.display());
                false
            }
        }
    }

    /// Reads the image file at `path` and encodes it as PNG bytes for clipboard writes.
    /// Returns `None` when the file cannot be read or decoded.
    pub fn read_image_png(&self, path: &Path) -> Option<Vec<u8>> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) => {
                warn!("Failed to read image {}: {e}", path.display());
                return None;
            }
        };
        self.writer.encode_png(&bytes)
    }
}

fn encode_webp(image: &RgbaImage) -> Option<Vec<u8>> {
    let encoder = webp::Encoder::from_rgba(&image.pixels, image.width, image.height);
    let mut config = webp::WebPConfig::new().ok()?;
    config.lossless = 0;
    config.quality = 75.0;
    config.alpha_compression = 1;
    config.use_sharp_yuv = 1;
    encoder
        .encode_advanced(&config)
        .ok()
        .map(|memory| memory.to_vec())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use super::*;

    const FORMATS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "bmp", "tiff"];

    /// Records the formats it is asked to write, writes deterministic bytes for the formats
    /// Kotlin's ImageIO supports, and decodes non-empty input to one 2x2 image.
    #[derive(Default)]
    pub(crate) struct Recorder(pub(crate) Mutex<Vec<String>>);

    impl ImageWriter for Recorder {
        fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool {
            self.0.lock().unwrap().push(format.to_owned());
            if data.is_empty() || !FORMATS.contains(&format) {
                return false;
            }
            if let Some(parent) = path.parent()
                && std::fs::create_dir_all(parent).is_err()
            {
                return false;
            }
            std::fs::write(path, format!("{format}:{}", data.len())).is_ok()
        }

        fn decode_rgba(&self, data: &[u8]) -> Option<RgbaImage> {
            (!data.is_empty()).then(|| RgbaImage {
                width: 2,
                height: 2,
                pixels: vec![255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 9, 9, 9, 255],
            })
        }

        fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>> {
            (!data.is_empty()).then(|| data.to_vec())
        }
    }

    #[test]
    fn webp_is_encoded_here_and_the_rest_by_the_platform() {
        let recorder = Arc::new(Recorder::default());
        let handler = DesktopImageHandler::new(recorder.clone());
        let dir = tempfile::tempdir().unwrap();
        assert!(handler.write_image(b"x", "JPEG", &dir.path().join("a.JPEG")));
        assert_eq!(*recorder.0.lock().unwrap(), ["jpeg"]);

        let path = dir.path().join("sub/b.webp");
        assert!(handler.write_image(b"x", "WebP", &path));
        let webp = std::fs::read(path).unwrap();
        assert_eq!((&webp[..4], &webp[8..12]), (&b"RIFF"[..], &b"WEBP"[..]));
        assert!(!handler.write_image(b"", "webp", &dir.path().join("c.webp")));
        assert!(!handler.write_image(b"x", "heic", &dir.path().join("d.heic")));
        assert_eq!(*recorder.0.lock().unwrap(), ["jpeg", "heic"]);
    }
}
