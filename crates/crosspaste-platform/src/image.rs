//! The platform half of writing a copied image to a file (Kotlin `ImageHandler.writeImage`).
//!
//! Each platform decodes the pasteboard's image data with its own codecs and encodes the formats
//! they write, so an image copied from a web page pastes into a file manager as a file of its
//! extension. WebP, which the native codecs do not write everywhere, is encoded by the capture
//! layer from [`ImageWriter::decode_rgba`]'s pixels.

use std::path::Path;

/// An image's pixels: rows of straight (not premultiplied) 8-bit RGBA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// One platform's image codecs.
pub trait ImageWriter: Send + Sync {
    /// Decodes `data` (as the pasteboard holds it) and writes it to `path` in `format` (a
    /// lowercase file extension), creating the parent directories. `false` when the data cannot
    /// be decoded, the platform does not write the format, or the file cannot be created.
    fn write_image(&self, data: &[u8], format: &str, path: &Path) -> bool;

    /// The pixels of the first image of `data`.
    fn decode_rgba(&self, data: &[u8]) -> Option<RgbaImage>;

    /// Decodes `data` and encodes the first image as PNG bytes (for clipboard writes).
    fn encode_png(&self, data: &[u8]) -> Option<Vec<u8>>;

    /// Encodes straight 8-bit RGBA pixels directly as PNG bytes (for clipboard writes when a
    /// format such as WebP was decoded by a bundled codec rather than the platform codec).
    fn encode_rgba_png(&self, _image: &RgbaImage) -> Option<Vec<u8>> {
        None
    }
}
