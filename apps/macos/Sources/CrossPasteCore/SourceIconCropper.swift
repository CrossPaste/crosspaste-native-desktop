import CoreGraphics
import Foundation

/// Image transformation applied during `ImageCache` decode, matching Kotlin desktop's
/// `AppSourceIconTransformer` hierarchy in `~/crosspaste-desktop`.
public enum SourceIconTransform: String, Hashable, Sendable {
    /// No transformation (standard image thumbnails).
    case none
    /// Symmetrically trims transparent padding (`AppSourceIconTrimTransformation`).
    case alphaTrim
    /// Symmetrically trims transparent padding then crops top 12%, bottom 12%, left 0%, right 12%
    /// for clipboard card top-right icons (`AppSourceIconCropTransformation`).
    case sideCardCrop
}

/// Exact 1:1 port of Kotlin `AppSourceIconAlphaTrim`, `AppSourceIconCropTransformation`, and
/// `AppSourceIconTrimTransformation` from `~/crosspaste-desktop`.
public enum SourceIconCropper {
    // MARK: - Constants (AppSourceIconAlphaTrim.kt)

    /// Pixels whose alpha byte is at or below this value are treated as transparent.
    /// Kept low so anti-aliased edge pixels survive the trim.
    public static let alphaThresholdByte: UInt8 = 4

    /// Safety margin kept around the alpha bounding box so that subtle shadows or
    /// glow pixels at the border of a Mac-style icon are not clipped.
    public static let marginRatio: Float = 0.025

    /// Trim thinner than this ratio of the shorter side is ignored.
    public static let minTrimRatio: Float = 0.02

    /// Typical transparent padding on each side of a Mac-style icon. Used only when
    /// sizing the decode request so that, after alpha trim (and any additional crop),
    /// the resulting bitmap still has roughly `sizePx` pixels along each dimension.
    public static let typicalPaddingRatio: Float = 0.075

    // MARK: - Constants (AppSourceIconCropTransformation.kt)

    public static let cropTop: Float = 0.12
    public static let cropBottom: Float = 0.12
    public static let cropLeft: Float = 0.0
    public static let cropRight: Float = 0.12

    // MARK: - Constants (AppSourceIconTrimTransformation.kt)

    /// Over-request 2x of the post-trim target so downsampling stays smooth.
    public static let trimOversampleFactor: Float = 2.0

    // MARK: - Request Size Calculation

    /// Over-requested decode size for `SideAppSourceIcon` (`AppSourceIconCropTransformation.requestSize`).
    public static func sideCardRequestSize(sizePx: Int) -> Int {
        guard sizePx > 0 else { return 1 }
        let trimFactor: Float = 1.0 - 2.0 * typicalPaddingRatio
        let cropFactor: Float = 1.0 - cropTop - cropBottom
        return max(Int((Float(sizePx) / (trimFactor * cropFactor)).rounded()), 1)
    }

    /// Over-requested decode size for `AppSourceIcon` (`AppSourceIconTrimTransformation.requestSize`).
    public static func trimRequestSize(sizePx: Int) -> Int {
        guard sizePx > 0 else { return 1 }
        let trimFactor: Float = 1.0 - 2.0 * typicalPaddingRatio
        return max(Int((Float(sizePx) * trimOversampleFactor / trimFactor).rounded()), 1)
    }

    /// Computes the rendered size for a side-card source icon inside `titleHeight` while capping
    /// horizontal width at `maxWidth` so wide/panoramic icons (e.g. synced from Linux desktop
    /// entries) cannot crowd out the card title and relative time.
    /// Square icons (`aspectRatio ≈ 1.158` after crop) fit well under `maxWidth` and fill the full
    /// `titleHeight` flush against the trailing edge.
    public static func sideCardDisplaySize(
        imageSize: CGSize,
        titleHeight: CGFloat,
        maxWidth: CGFloat
    ) -> CGSize {
        let clampedMaxWidth = max(maxWidth, 1)
        let clampedHeight = max(titleHeight, 1)
        guard imageSize.width > 0, imageSize.height > 0 else {
            return CGSize(width: min(clampedHeight, clampedMaxWidth), height: clampedHeight)
        }
        let naturalWidth = clampedHeight * (imageSize.width / imageSize.height)
        if naturalWidth <= clampedMaxWidth {
            return CGSize(width: naturalWidth, height: clampedHeight)
        }
        let scaledHeight = clampedMaxWidth * (imageSize.height / imageSize.width)
        return CGSize(width: clampedMaxWidth, height: scaledHeight)
    }

    // MARK: - CGImage Transformation

    /// Applies the specified `SourceIconTransform` to a `CGImage`.
    public static func apply(_ transform: SourceIconTransform, to image: CGImage) -> CGImage {
        switch transform {
        case .none:
            return image
        case .alphaTrim:
            return trimTransparentPadding(image)
        case .sideCardCrop:
            return cropForSideCard(image)
        }
    }

    /// Port of `AppSourceIconTrimTransformation.transform`.
    public static func trimTransparentPadding(_ image: CGImage) -> CGImage {
        let width = image.width
        let height = image.height
        guard width >= 4, height >= 4 else { return image }

        guard let pixels = readRGBA8888Pixels(from: image) else { return image }
        let trim = detectSymmetricTrim(rgbaPixels: pixels, width: width, height: height)
        guard let rect = trimCropRect(width: width, height: height, trim: trim) else {
            return image
        }
        return image.cropping(to: rect) ?? image
    }

    /// Port of `AppSourceIconCropTransformation.transform`.
    public static func cropForSideCard(_ image: CGImage) -> CGImage {
        let width = image.width
        let height = image.height
        guard width >= 4, height >= 4 else { return image }

        let trim: Int
        if let pixels = readRGBA8888Pixels(from: image) {
            trim = detectSymmetricTrim(rgbaPixels: pixels, width: width, height: height)
        } else {
            trim = 0
        }

        guard let rect = sideCardCropRect(width: width, height: height, trim: trim) else {
            return image
        }
        return image.cropping(to: rect) ?? image
    }

    // MARK: - Core Geometry & Alpha Detection

    /// Port of `AppSourceIconAlphaTrim.detectSymmetricTrim`.
    /// Expects tightly packed 4-byte-per-pixel RGBA8888 (top-down row order, alpha at byte 3).
    public static func detectSymmetricTrim(
        rgbaPixels: [UInt8],
        width: Int,
        height: Int
    ) -> Int {
        guard width > 0, height > 0, rgbaPixels.count >= width * height * 4 else {
            return 0
        }
        guard let bounds = findContentBounds(rgbaPixels: rgbaPixels, width: width, height: height) else {
            return 0
        }
        let minPadding = min(
            bounds.left,
            bounds.top,
            width - 1 - bounds.right,
            height - 1 - bounds.bottom
        )
        return resolveTrim(minPadding: minPadding, shortSide: min(width, height))
    }

    /// Computes the crop rectangle for `AppSourceIconTrimTransformation`, or `nil` when no trim applies.
    public static func trimCropRect(width: Int, height: Int, trim: Int) -> CGRect? {
        guard trim > 0 else { return nil }
        let trimmedWidth = width - 2 * trim
        let trimmedHeight = height - 2 * trim
        guard trimmedWidth > 0, trimmedHeight > 0 else { return nil }
        return CGRect(x: trim, y: trim, width: trimmedWidth, height: trimmedHeight)
    }

    /// Computes the crop rectangle for `AppSourceIconCropTransformation`.
    public static func sideCardCropRect(width: Int, height: Int, trim: Int) -> CGRect? {
        let trimmedWidth = width - 2 * trim
        let trimmedHeight = height - 2 * trim
        guard trimmedWidth > 0, trimmedHeight > 0 else { return nil }

        let left = trim + Int((Float(trimmedWidth) * cropLeft).rounded())
        let top = trim + Int((Float(trimmedHeight) * cropTop).rounded())
        let right = trim + trimmedWidth - Int((Float(trimmedWidth) * cropRight).rounded())
        let bottom = trim + trimmedHeight - Int((Float(trimmedHeight) * cropBottom).rounded())

        let outWidth = max(right - left, 1)
        let outHeight = max(bottom - top, 1)
        return CGRect(x: left, y: top, width: outWidth, height: outHeight)
    }

    // MARK: - Private Helpers

    private struct ContentBounds {
        let left: Int
        let top: Int
        let right: Int
        let bottom: Int
    }

    private static func readRGBA8888Pixels(from image: CGImage) -> [UInt8]? {
        let width = image.width
        let height = image.height
        guard width > 0, height > 0 else { return nil }
        let bytesPerRow = width * 4
        var buffer = [UInt8](repeating: 0, count: bytesPerRow * height)
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
        let drawn: Bool = buffer.withUnsafeMutableBytes { rawBuf in
            guard let baseAddress = rawBuf.baseAddress,
                  let ctx = CGContext(
                      data: baseAddress,
                      width: width,
                      height: height,
                      bitsPerComponent: 8,
                      bytesPerRow: bytesPerRow,
                      space: colorSpace,
                      bitmapInfo: bitmapInfo
                  )
            else {
                return false
            }
            ctx.interpolationQuality = .none
            ctx.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        return drawn ? buffer : nil
    }

    private static func findContentBounds(
        rgbaPixels: [UInt8],
        width: Int,
        height: Int
    ) -> ContentBounds? {
        var top = 0
        while top < height && isRowTransparent(rgbaPixels, width: width, y: top) {
            top += 1
        }
        if top == height { return nil }

        var bottom = height - 1
        while bottom > top && isRowTransparent(rgbaPixels, width: width, y: bottom) {
            bottom -= 1
        }

        var left = 0
        while left < width && isColumnTransparent(rgbaPixels, width: width, x: left, yStart: top, yEnd: bottom) {
            left += 1
        }

        var right = width - 1
        while right > left && isColumnTransparent(rgbaPixels, width: width, x: right, yStart: top, yEnd: bottom) {
            right -= 1
        }

        return ContentBounds(left: left, top: top, right: right, bottom: bottom)
    }

    private static func isRowTransparent(_ pixels: [UInt8], width: Int, y: Int) -> Bool {
        var offset = y * width * 4 + 3
        for _ in 0..<width {
            if pixels[offset] > alphaThresholdByte { return false }
            offset += 4
        }
        return true
    }

    private static func isColumnTransparent(
        _ pixels: [UInt8],
        width: Int,
        x: Int,
        yStart: Int,
        yEnd: Int
    ) -> Bool {
        let rowStride = width * 4
        var offset = (yStart * width + x) * 4 + 3
        for _ in yStart...yEnd {
            if pixels[offset] > alphaThresholdByte { return false }
            offset += rowStride
        }
        return true
    }

    private static func resolveTrim(minPadding: Int, shortSide: Int) -> Int {
        let marginPx = Int((Float(shortSide) * marginRatio).rounded())
        let minTrimPx = max(Int((Float(shortSide) * minTrimRatio).rounded()), 1)
        let appliedTrim = max(minPadding - marginPx, 0)
        return appliedTrim < minTrimPx ? 0 : appliedTrim
    }
}
