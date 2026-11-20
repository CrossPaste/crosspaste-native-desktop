import AppKit
import Foundation
import ImageIO

/// Lightweight in-memory image cache that decodes thumbnails and source app icons off the main thread.
public final class ImageCache: @unchecked Sendable {
    public static let shared = ImageCache()

    private let cache = NSCache<NSString, NSImage>()
    private let decodeQueue = DispatchQueue(
        label: "com.crosspaste.macos.image-decode",
        qos: .userInitiated,
        attributes: .concurrent
    )

    public init() {
        cache.countLimit = 256
    }

    public func cachedImage(forPath path: String, maxPixelSize: Int) -> NSImage? {
        cache.object(forKey: cacheKey(path: path, maxPixelSize: maxPixelSize))
    }

    public func loadImage(
        path: String,
        maxPixelSize: Int,
        completion: @escaping @MainActor (NSImage?) -> Void
    ) {
        let key = cacheKey(path: path, maxPixelSize: maxPixelSize)
        if let existing = cache.object(forKey: key) {
            Task { @MainActor in
                completion(existing)
            }
            return
        }

        decodeQueue.async { [weak self] in
            let decoded = Self.decodeThumbnail(atPath: path, maxPixelSize: maxPixelSize)
            if let decoded {
                self?.cache.setObject(decoded, forKey: key)
            }
            Task { @MainActor in
                completion(decoded)
            }
        }
    }

    private func cacheKey(path: String, maxPixelSize: Int) -> NSString {
        "\(path)#\(maxPixelSize)" as NSString
    }

    private static func decodeThumbnail(atPath path: String, maxPixelSize: Int) -> NSImage? {
        let url = URL(fileURLWithPath: path)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else {
            return NSImage(contentsOfFile: path)
        }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
        ]
        if let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) {
            return NSImage(cgImage: cgImage, size: NSSize(width: cgImage.width, height: cgImage.height))
        }
        return NSImage(contentsOfFile: path)
    }
}
