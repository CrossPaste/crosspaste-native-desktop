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

// MARK: - Card Drag & Drop Provider (Full Content & Multi-File Support)

public enum CardDragProvider {
    /// Resolves all existing file URLs from a full paste detail (or falls back to the card's primary path).
    public static func fileURLs(for card: PasteCardViewModel, detail: PasteDetailViewModel?) -> [URL] {
        if let detail, !detail.filePaths.isEmpty {
            let existing = detail.filePaths
                .filter { FileManager.default.fileExists(atPath: $0) }
                .map { URL(fileURLWithPath: $0) }
            if !existing.isEmpty {
                return existing
            }
        }
        if let fallback = card.primaryFilePath ?? card.thumbnailPath,
           FileManager.default.fileExists(atPath: fallback)
        {
            return [URL(fileURLWithPath: fallback)]
        }
        return []
    }

    /// Builds an `NSItemProvider` carrying the paste's full, non-truncated payload by loading
    /// `PasteDetailViewModel` on demand via `loadDetail`.
    public static func makeItemProvider(
        for card: PasteCardViewModel,
        loadDetail: @escaping () -> PasteDetailViewModel?
    ) -> NSItemProvider {
        let detail = loadDetail()

        switch card.kind {
        case .image, .file:
            let urls = fileURLs(for: card, detail: detail)
            if let first = urls.first {
                if let provider = NSItemProvider(contentsOf: first) {
                    return provider
                }
                return NSItemProvider(object: first as NSURL)
            }
            return NSItemProvider(object: (detail?.fullText ?? card.preview) as NSString)

        case .url:
            let raw = detail?.url ?? card.urlRaw ?? card.preview
            let provider = NSItemProvider()
            if let url = URL(string: raw) {
                provider.registerObject(url as NSURL, visibility: .all)
            }
            provider.registerObject(raw as NSString, visibility: .all)
            return provider

        case .color:
            let argb = detail?.colorArgb ?? card.colorArgb
            let hex = argb.map { ColorFormatting.hexString(fromArgb: $0) } ?? card.preview
            return NSItemProvider(object: hex as NSString)

        case .html:
            let provider = NSItemProvider()
            if let html = detail?.html, let data = html.data(using: .utf8) {
                provider.registerDataRepresentation(
                    forTypeIdentifier: UTType.html.identifier,
                    visibility: .all
                ) { completion in
                    completion(data, nil)
                    return nil
                }
            }
            let fullText = detail?.fullText ?? card.preview
            if let textData = fullText.data(using: .utf8) {
                provider.registerDataRepresentation(
                    forTypeIdentifier: UTType.utf8PlainText.identifier,
                    visibility: .all
                ) { completion in
                    completion(textData, nil)
                    return nil
                }
            }
            return provider

        case .rtf:
            let provider = NSItemProvider()
            if let rtf = detail?.rtf, let data = rtf.data(using: .utf8) {
                provider.registerDataRepresentation(
                    forTypeIdentifier: UTType.rtf.identifier,
                    visibility: .all
                ) { completion in
                    completion(data, nil)
                    return nil
                }
            }
            let fullText = detail?.fullText ?? card.preview
            if let textData = fullText.data(using: .utf8) {
                provider.registerDataRepresentation(
                    forTypeIdentifier: UTType.utf8PlainText.identifier,
                    visibility: .all
                ) { completion in
                    completion(textData, nil)
                    return nil
                }
            }
            return provider

        case .text, .unknown:
            let fullText = detail?.fullText ?? card.preview
            return NSItemProvider(object: fullText as NSString)
        }
    }
}

/// AppKit dragging source overlay used for multi-file/multi-image cards so a single drag gesture
/// delivers every file `NSURL` as an individual `NSDraggingItem` to Finder and external apps,
/// while passing single clicks, double-clicks, and context menus straight through.
public struct MultiFileDragOverlay: NSViewRepresentable {
    public let resolveFileURLs: () -> [URL]

    public init(resolveFileURLs: @escaping () -> [URL]) {
        self.resolveFileURLs = resolveFileURLs
    }

    public func makeNSView(context: Context) -> MultiFileDragNSView {
        let view = MultiFileDragNSView()
        view.resolveFileURLs = resolveFileURLs
        return view
    }

    public func updateNSView(_ nsView: MultiFileDragNSView, context: Context) {
        nsView.resolveFileURLs = resolveFileURLs
    }
}

public final class MultiFileDragNSView: NSView, NSDraggingSource {
    var resolveFileURLs: (() -> [URL])?
    private var mouseDownEvent: NSEvent?
    private var mouseDownPoint: NSPoint = .zero
    private var didStartDrag = false

    public override func mouseDown(with event: NSEvent) {
        mouseDownEvent = event
        mouseDownPoint = convert(event.locationInWindow, from: nil)
        didStartDrag = false
        super.mouseDown(with: event)
    }

    public override func mouseDragged(with event: NSEvent) {
        guard !didStartDrag, let startEvent = mouseDownEvent else {
            super.mouseDragged(with: event)
            return
        }
        let current = convert(event.locationInWindow, from: nil)
        let dx = current.x - mouseDownPoint.x
        let dy = current.y - mouseDownPoint.y
        guard hypot(dx, dy) >= 5 else {
            return
        }

        let urls = resolveFileURLs?() ?? []
        guard urls.count > 1 else {
            super.mouseDragged(with: event)
            return
        }

        didStartDrag = true
        let icon = NSWorkspace.shared.icon(forFile: urls[0].path)
        icon.size = NSSize(width: 48, height: 48)
        let draggingItems: [NSDraggingItem] = urls.enumerated().map { idx, url in
            let item = NSDraggingItem(pasteboardWriter: url as NSURL)
            let frame = NSRect(
                x: current.x - 24 + CGFloat(min(idx, 3) * 4),
                y: current.y - 24 - CGFloat(min(idx, 3) * 4),
                width: 48,
                height: 48
            )
            item.setDraggingFrame(frame, contents: icon)
            return item
        }
        beginDraggingSession(with: draggingItems, event: startEvent, source: self)
    }

    public override func mouseUp(with event: NSEvent) {
        mouseDownEvent = nil
        didStartDrag = false
        super.mouseUp(with: event)
    }

    public func draggingSession(
        _ session: NSDraggingSession,
        sourceOperationMaskFor context: NSDraggingContext
    ) -> NSDragOperation {
        .copy
    }
}
