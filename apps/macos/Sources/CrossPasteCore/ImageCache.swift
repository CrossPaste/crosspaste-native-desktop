import AppKit
import Foundation
import ImageIO
import SwiftUI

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

    public func cachedImage(
        forPath path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform = .none
    ) -> NSImage? {
        cache.object(forKey: cacheKey(path: path, maxPixelSize: maxPixelSize, transform: transform))
    }

    public func loadImage(
        path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform = .none,
        completion: @escaping @MainActor (NSImage?) -> Void
    ) {
        let key = cacheKey(path: path, maxPixelSize: maxPixelSize, transform: transform)
        if let existing = cache.object(forKey: key) {
            Task { @MainActor in
                completion(existing)
            }
            return
        }

        decodeQueue.async { [weak self] in
            let decoded = Self.decodeThumbnail(atPath: path, maxPixelSize: maxPixelSize, transform: transform)
            if let decoded {
                self?.cache.setObject(decoded, forKey: key)
            }
            Task { @MainActor in
                completion(decoded)
            }
        }
    }

    private func cacheKey(path: String, maxPixelSize: Int, transform: SourceIconTransform) -> NSString {
        if transform == .none {
            return "\(path)#\(maxPixelSize)" as NSString
        }
        return "\(path)#\(maxPixelSize)#\(transform.rawValue)" as NSString
    }

    private static func decodeThumbnail(
        atPath path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform
    ) -> NSImage? {
        let url = URL(fileURLWithPath: path)
        if let source = CGImageSourceCreateWithURL(url as CFURL, nil) {
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceShouldCacheImmediately: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
            ]
            if let cgImage = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary) {
                let output = SourceIconCropper.apply(transform, to: cgImage)
                return NSImage(cgImage: output, size: NSSize(width: output.width, height: output.height))
            }
        }
        guard let fallback = NSImage(contentsOfFile: path) else { return nil }
        if transform != .none,
           let cgImage = fallback.cgImage(forProposedRect: nil, context: nil, hints: nil)
        {
            let output = SourceIconCropper.apply(transform, to: cgImage)
            return NSImage(cgImage: output, size: NSSize(width: output.width, height: output.height))
        }
        return fallback
    }
}

/// SwiftUI view that renders a cached image or decodes it off the main thread via `ImageCache`,
/// distinguishing loading, loaded, and failed states so corrupt/missing images never spin forever.
public struct AsyncCachedImage<Placeholder: View, Failure: View>: View {
    private enum LoadState {
        case loading
        case loaded(NSImage)
        case failed
    }

    public let path: String
    public let maxPixelSize: Int
    public let transform: SourceIconTransform
    public let fixedHeight: CGFloat?
    public let maxWidth: CGFloat?
    @ViewBuilder public let placeholder: () -> Placeholder
    @ViewBuilder public let failure: () -> Failure

    @State private var state: LoadState = .loading

    public init(
        path: String,
        maxPixelSize: Int,
        transform: SourceIconTransform = .none,
        fixedHeight: CGFloat? = nil,
        maxWidth: CGFloat? = nil,
        @ViewBuilder placeholder: @escaping () -> Placeholder,
        @ViewBuilder failure: @escaping () -> Failure
    ) {
        self.path = path
        self.maxPixelSize = maxPixelSize
        self.transform = transform
        self.fixedHeight = fixedHeight
        self.maxWidth = maxWidth
        self.placeholder = placeholder
        self.failure = failure
    }

    @ViewBuilder
    private func renderedImage(_ image: NSImage) -> some View {
        if let fixedHeight {
            let capWidth = maxWidth ?? .greatestFiniteMagnitude
            let displaySize = SourceIconCropper.sideCardDisplaySize(
                imageSize: image.size,
                titleHeight: fixedHeight,
                maxWidth: capWidth
            )
            Image(nsImage: image)
                .resizable()
                .interpolation(.high)
                .frame(width: displaySize.width, height: displaySize.height)
                .frame(width: displaySize.width, height: fixedHeight, alignment: .trailing)
        } else {
            Image(nsImage: image)
                .resizable()
                .interpolation(.high)
                .scaledToFit()
        }
    }

    public var body: some View {
        Group {
            if let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPixelSize, transform: transform) {
                renderedImage(cached)
            } else {
                switch state {
                case .loading:
                    placeholder()
                case let .loaded(image):
                    renderedImage(image)
                case .failed:
                    failure()
                }
            }
        }
        .task(id: "\(path)#\(maxPixelSize)#\(transform.rawValue)") {
            if let cached = ImageCache.shared.cachedImage(forPath: path, maxPixelSize: maxPixelSize, transform: transform) {
                state = .loaded(cached)
                return
            }
            state = .loading
            let expectedPath = path
            let expectedSize = maxPixelSize
            let expectedTransform = transform
            ImageCache.shared.loadImage(
                path: expectedPath,
                maxPixelSize: expectedSize,
                transform: expectedTransform
            ) { image in
                guard path == expectedPath && maxPixelSize == expectedSize && transform == expectedTransform else { return }
                if let image {
                    state = .loaded(image)
                } else {
                    state = .failed
                }
            }
        }
    }
}
