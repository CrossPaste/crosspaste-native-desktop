import AppKit
import AVFoundation
import CrossPasteFFI
import Foundation
import ImageIO
import SwiftUI
import UniformTypeIdentifiers
import Vision

// MARK: - Rich Text (HTML / RTF) Preview Cache

public final class RichTextPreviewCache: @unchecked Sendable {
    public static let shared = RichTextPreviewCache()

    private let cache = NSCache<NSString, NSAttributedString>()
    private let queue = DispatchQueue(
        label: "com.crosspaste.macos.richtext-preview",
        qos: .userInitiated,
        attributes: .concurrent
    )

    public init() {
        cache.countLimit = 128
    }

    public func cached(key: String) -> NSAttributedString? {
        cache.object(forKey: key as NSString)
    }

    public func loadAttributedString(
        cacheKey: String,
        html: String?,
        rtf: String?,
        completion: @escaping @MainActor (NSAttributedString?) -> Void
    ) {
        if let existing = cache.object(forKey: cacheKey as NSString) {
            Task { @MainActor in
                completion(existing)
            }
            return
        }

        queue.async { [weak self] in
            let parsed: NSAttributedString?
            if let html, let data = html.data(using: .utf8) {
                parsed = try? NSAttributedString(
                    data: data,
                    options: [
                        .documentType: NSAttributedString.DocumentType.html,
                        .characterEncoding: String.Encoding.utf8.rawValue,
                    ],
                    documentAttributes: nil
                )
            } else if let rtf, let data = rtf.data(using: .utf8) {
                parsed = try? NSAttributedString(
                    data: data,
                    options: [.documentType: NSAttributedString.DocumentType.rtf],
                    documentAttributes: nil
                )
            } else {
                parsed = nil
            }

            if let parsed {
                self?.cache.setObject(parsed, forKey: cacheKey as NSString)
            }
            Task { @MainActor in
                completion(parsed)
            }
        }
    }
}

// MARK: - Animated Image (GIF / Animated WebP) Support

public enum AnimatedImageDetector {
    public static func isAnimatedImage(atPath path: String) -> Bool {
        let ext = (path as NSString).pathExtension.lowercased()
        guard ext == "gif" || ext == "webp" || ext == "apng" || ext == "png" else {
            return false
        }
        let url = URL(fileURLWithPath: path)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else {
            return false
        }
        return CGImageSourceGetCount(source) > 1
    }
}

/// Native AppKit `NSImageView` wrapper with `animates = true` for smooth GIF/animated WebP playback.
public struct AnimatedImageView: NSViewRepresentable {
    public let path: String

    public init(path: String) {
        self.path = path
    }

    public func makeNSView(context: Context) -> NSImageView {
        let view = NSImageView()
        view.imageScaling = .scaleProportionallyDown
        view.imageAlignment = .alignCenter
        view.animates = true
        view.canDrawSubviewsIntoLayer = true
        return view
    }

    public func updateNSView(_ nsView: NSImageView, context: Context) {
        if context.coordinator.loadedPath != path {
            context.coordinator.loadedPath = path
            nsView.image = NSImage(contentsOfFile: path)
            nsView.animates = true
        }
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    public final class Coordinator {
        var loadedPath: String?
    }
}

// MARK: - Video Thumbnail Cache & Extension Check

public final class VideoThumbnailCache: @unchecked Sendable {
    public static let shared = VideoThumbnailCache()

    private static let videoExtensions: Set<String> = [
        "mp4", "mov", "m4v", "mkv", "avi", "webm", "wmv", "flv", "mpeg", "mpg", "3gp",
    ]

    private let cache = NSCache<NSString, NSImage>()
    private let queue = DispatchQueue(
        label: "com.crosspaste.macos.video-thumb",
        qos: .userInitiated,
        attributes: .concurrent
    )

    public init() {
        cache.countLimit = 128
    }

    public static func isVideoFile(path: String) -> Bool {
        let ext = (path as NSString).pathExtension.lowercased()
        return videoExtensions.contains(ext)
    }

    public func cachedThumbnail(forPath path: String) -> NSImage? {
        cache.object(forKey: path as NSString)
    }

    public func loadThumbnail(
        path: String,
        maxPixelSize: CGFloat = 512,
        completion: @escaping @MainActor (NSImage?) -> Void
    ) {
        if let existing = cache.object(forKey: path as NSString) {
            Task { @MainActor in
                completion(existing)
            }
            return
        }

        queue.async { [weak self] in
            let url = URL(fileURLWithPath: path)
            let asset = AVURLAsset(url: url)
            let generator = AVAssetImageGenerator(asset: asset)
            generator.appliesPreferredTrackTransform = true
            generator.maximumSize = CGSize(width: maxPixelSize, height: maxPixelSize)
            let time = CMTime(seconds: 0.1, preferredTimescale: 600)
            let image: NSImage?
            if let cgImage = try? generator.copyCGImage(at: time, actualTime: nil) {
                image = NSImage(cgImage: cgImage, size: NSSize(width: cgImage.width, height: cgImage.height))
            } else {
                image = nil
            }
            if let image {
                self?.cache.setObject(image, forKey: path as NSString)
            }
            Task { @MainActor in
                completion(image)
            }
        }
    }
}

// MARK: - Image OCR Service (macOS Vision framework)

public enum ImageOCRService {
    public static func recognizeText(
        atPath path: String,
        completion: @escaping @MainActor (Result<String, Error>) -> Void
    ) {
        DispatchQueue.global(qos: .userInitiated).async {
            let url = URL(fileURLWithPath: path)
            guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
                  let cgImage = CGImageSourceCreateImageAtIndex(source, 0, nil)
            else {
                Task { @MainActor in
                    completion(.failure(NSError(
                        domain: "CrossPaste.OCR",
                        code: 1,
                        userInfo: [NSLocalizedDescriptionKey: "Unable to read image for OCR."]
                    )))
                }
                return
            }

            let request = VNRecognizeTextRequest()
            request.recognitionLevel = .accurate
            request.usesLanguageCorrection = true
            let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
            do {
                try handler.perform([request])
                let lines = (request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
                let text = lines.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
                Task { @MainActor in
                    completion(.success(text))
                }
            } catch {
                Task { @MainActor in
                    completion(.failure(error))
                }
            }
        }
    }
}

// MARK: - Card Drag & Drop Provider

public enum CardDragProvider {
    public static func makeItemProvider(for card: PasteCardViewModel) -> NSItemProvider {
        switch card.kind {
        case .image, .file:
            if let filePath = card.primaryFilePath ?? card.thumbnailPath,
               FileManager.default.fileExists(atPath: filePath)
            {
                let url = URL(fileURLWithPath: filePath)
                if let provider = NSItemProvider(contentsOf: url) {
                    return provider
                }
                return NSItemProvider(object: url as NSURL)
            }
            return NSItemProvider(object: card.preview as NSString)

        case .url:
            if let raw = card.urlRaw, let url = URL(string: raw) {
                return NSItemProvider(object: url as NSURL)
            }
            return NSItemProvider(object: (card.urlRaw ?? card.preview) as NSString)

        case .color:
            let hex = card.colorArgb.map { ColorFormatting.hexString(fromArgb: $0) } ?? card.preview
            return NSItemProvider(object: hex as NSString)

        case .text, .html, .rtf, .unknown:
            return NSItemProvider(object: card.preview as NSString)
        }
    }
}
