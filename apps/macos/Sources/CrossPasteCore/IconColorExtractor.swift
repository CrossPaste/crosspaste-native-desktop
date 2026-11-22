import AppKit
import CoreGraphics
import Foundation
import ImageIO

/// 1:1 Swift port of Kotlin `DesktopIconColorExtractor.kt`: extracts a deterministic dominant
/// header background color from a cached source application icon using K-means++ clustering,
/// modern hue weighting, hue preference ranking, and HSV background enhancement.
public final class IconColorExtractor: @unchecked Sendable {
    public static let shared = IconColorExtractor()

    private let lock = NSLock()
    private var cache: [String: Int32?] = [:]
    private var inFlight: [String: [@MainActor (Int32?) -> Void]] = [:]
    private let workQueue = DispatchQueue(
        label: "com.crosspaste.macos.icon-color-extractor",
        qos: .userInitiated,
        attributes: .concurrent
    )

    public init() {}

    public func cachedColorArgb(forPath path: String) -> Int32?? {
        lock.lock()
        defer { lock.unlock() }
        return cache[path]
    }

    public func extractColorArgb(
        forPath path: String,
        completion: @escaping @MainActor (Int32?) -> Void
    ) {
        lock.lock()
        if let existing = cache[path] {
            lock.unlock()
            Task { @MainActor in
                completion(existing)
            }
            return
        }
        if inFlight[path] != nil {
            inFlight[path]?.append(completion)
            lock.unlock()
            return
        }
        inFlight[path] = [completion]
        lock.unlock()

        workQueue.async { [weak self] in
            guard let self else { return }
            let argb = Self.extractFromFile(atPath: path)
            self.lock.lock()
            self.cache[path] = argb
            let callbacks = self.inFlight.removeValue(forKey: path) ?? []
            self.lock.unlock()
            Task { @MainActor in
                for callback in callbacks {
                    callback(argb)
                }
            }
        }
    }

    public static func extractFromFile(atPath path: String) -> Int32? {
        let url = URL(fileURLWithPath: path)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil),
              let cgImage = CGImageSourceCreateImageAtIndex(source, 0, nil)
        else {
            return nil
        }
        return extractDominantColorArgb(from: cgImage)
    }

    public static func extractDominantColorArgb(from cgImage: CGImage) -> Int32? {
        let width = cgImage.width
        let height = cgImage.height
        guard width > 0, height > 0 else { return nil }

        let bytesPerPixel = 4
        let bytesPerRow = width * bytesPerPixel
        var rawData = [UInt8](repeating: 0, count: height * bytesPerRow)
        guard let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(
                data: &rawData,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: bytesPerRow,
                space: colorSpace,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue | CGBitmapInfo.byteOrder32Big.rawValue
              )
        else {
            return nil
        }

        context.draw(cgImage, in: CGRect(x: 0, y: 0, width: width, height: height))

        var pixels: [PixelColor] = []
        let sampleStep = max(1, min(width, height) / 50)

        var x = 0
        while x < width {
            var y = 0
            while y < height {
                let offset = y * bytesPerRow + x * bytesPerPixel
                let a = Int(rawData[offset + 3])
                if a >= 128 {
                    // Un-premultiply RGB channels safely.
                    let r = min(255, Int(rawData[offset]) * 255 / max(1, a))
                    let g = min(255, Int(rawData[offset + 1]) * 255 / max(1, a))
                    let b = min(255, Int(rawData[offset + 2]) * 255 / max(1, a))

                    if !isNearWhiteOrBlack(r: r, g: g, b: b) {
                        let hsv = rgbToHsv(r: r, g: g, b: b)
                        let brightness = (r + g + b) / 3
                        if (40...230).contains(brightness) && hsv.s >= 0.2 {
                            pixels.append(PixelColor(r: r, g: g, b: b))
                        }
                    }
                }
                y += sampleStep
            }
            x += sampleStep
        }

        let clusters = extractColorsWithKMeans(pixels: pixels, clusterCount: 5)
        return selectBestBackgroundColorArgb(clusters: clusters)
    }

    // MARK: - K-Means++ & Color Selection (1:1 with DesktopIconColorExtractor.kt)

    private struct PixelColor {
        let r: Int
        let g: Int
        let b: Int
    }

    private struct ColorCluster {
        var r: Int
        var g: Int
        var b: Int
        var count: Int
    }

    private struct SeededRNG {
        private var state: UInt64

        init(seed: Int) {
            self.state = UInt64(bitPattern: Int64(seed)) ^ 0x5DEECE66D
            if self.state == 0 {
                self.state = 0x9E37_79B9_7F4A_7C15
            }
        }

        mutating func nextDouble() -> Double {
            // SplitMix64 for deterministic cross-run weighted selection.
            state &+= 0x9E37_79B9_7F4A_7C15
            var z = state
            z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
            z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
            z = z ^ (z >> 31)
            return Double(z >> 11) / Double(1 << 53)
        }
    }

    private static func extractColorsWithKMeans(
        pixels: [PixelColor],
        clusterCount: Int
    ) -> [ColorCluster] {
        guard !pixels.isEmpty else {
            return [ColorCluster(r: 128, g: 128, b: 128, count: 1)]
        }

        let initialClusters = kMeansPlusPlus(pixels: pixels, k: min(clusterCount, pixels.count))
        let finalClusters = performStableKMeans(pixels: pixels, initialClusters: initialClusters)

        return finalClusters
            .map { cluster -> ColorCluster in
                let hsv = rgbToHsv(r: cluster.r, g: cluster.g, b: cluster.b)
                let weight = modernColorWeight(hue: hsv.h)
                return ColorCluster(
                    r: cluster.r,
                    g: cluster.g,
                    b: cluster.b,
                    count: Int(Float(cluster.count) * weight)
                )
            }
            .sorted { $0.count > $1.count }
    }

    private static func kMeansPlusPlus(pixels: [PixelColor], k: Int) -> [ColorCluster] {
        var clusters: [ColorCluster] = []
        let seed = pixels.reduce(0) { acc, pixel in
            acc ^ (pixel.r * 31 + pixel.g * 37 + pixel.b * 41)
        }
        var rng = SeededRNG(seed: seed)

        let sortedByBrightness = pixels.sorted { ($0.r + $0.g + $0.b) / 3 < ($1.r + $1.g + $1.b) / 3 }
        let firstCenter = sortedByBrightness[sortedByBrightness.count / 2]
        clusters.append(ColorCluster(r: firstCenter.r, g: firstCenter.g, b: firstCenter.b, count: 0))

        if k > 1 {
            for _ in 0..<(k - 1) {
                let distances = pixels.map { pixel in
                    clusters.map { colorDistance(pixel, $0) }.min() ?? 0.0
                }
                let selectedIndex = weightedSelection(weights: distances, rng: &rng)
                let selectedPixel = pixels[selectedIndex]
                clusters.append(ColorCluster(r: selectedPixel.r, g: selectedPixel.g, b: selectedPixel.b, count: 0))
            }
        }
        return clusters
    }

    private static func weightedSelection(weights: [Double], rng: inout SeededRNG) -> Int {
        let total = weights.reduce(0.0, +)
        guard total > 0 else { return 0 }
        let target = rng.nextDouble() * total
        var cumulative = 0.0
        for (i, w) in weights.enumerated() {
            cumulative += w
            if target <= cumulative {
                return i
            }
        }
        return max(0, weights.count - 1)
    }

    private static func performStableKMeans(
        pixels: [PixelColor],
        initialClusters: [ColorCluster]
    ) -> [ColorCluster] {
        var clusters = initialClusters
        let maxIterations = 30
        let convergenceThreshold = 0.01

        for _ in 0..<maxIterations {
            var sums = Array(repeating: ColorCluster(r: 0, g: 0, b: 0, count: 0), count: clusters.count)
            for pixel in pixels {
                var nearestIndex = 0
                var nearestDist = Double.greatestFiniteMagnitude
                for i in clusters.indices {
                    let dist = colorDistance(pixel, clusters[i])
                    if dist < nearestDist {
                        nearestDist = dist
                        nearestIndex = i
                    }
                }
                sums[nearestIndex].r += pixel.r
                sums[nearestIndex].g += pixel.g
                sums[nearestIndex].b += pixel.b
                sums[nearestIndex].count += 1
            }

            var totalMovement = 0.0
            for i in clusters.indices {
                if sums[i].count > 0 {
                    let old = clusters[i]
                    let newR = sums[i].r / sums[i].count
                    let newG = sums[i].g / sums[i].count
                    let newB = sums[i].b / sums[i].count
                    let dr = Double(old.r - newR)
                    let dg = Double(old.g - newG)
                    let db = Double(old.b - newB)
                    totalMovement += sqrt(dr * dr + dg * dg + db * db)
                    clusters[i] = ColorCluster(r: newR, g: newG, b: newB, count: sums[i].count)
                } else {
                    clusters[i].count = 0
                }
            }

            if totalMovement < convergenceThreshold {
                break
            }
        }

        return clusters.sorted { $0.count > $1.count }
    }

    private static func modernColorWeight(hue: Float) -> Float {
        switch hue {
        case 220...260: return 1.3
        case 180..<220: return 1.25
        case 260...300: return 1.25
        case 10...30: return 1.2
        case 140..<180: return 1.2
        case 300...340: return 1.2
        case 80..<140: return 1.1
        case 0..<10, 340...360: return 1.1
        case 40..<80: return 0.9
        default: return 1.0
        }
    }

    private static func huePreferRank(_ h: Float) -> Int {
        if h >= 200 && h <= 260 { return 1 } // Blue
        if h >= 80 && h <= 160 { return 2 } // Green
        if h <= 40 || h >= 320 { return 3 } // Red
        if h > 40 && h < 80 { return 4 } // Yellow
        return 5
    }

    private static func saturation(_ c: ColorCluster) -> Float {
        let mx = Float(max(c.r, max(c.g, c.b)))
        let mn = Float(min(c.r, min(c.g, c.b)))
        return mx == 0 ? 0 : (mx - mn) / mx
    }

    private static func selectBestBackgroundColorArgb(clusters: [ColorCluster]) -> Int32 {
        let filtered = clusters.filter { c in
            let brightness = (c.r + c.g + c.b) / 3
            return (60...200).contains(brightness)
        }
        let candidates = filtered.isEmpty ? clusters : filtered
        let best = candidates.sorted { lhs, rhs in
            let lhsRank = huePreferRank(rgbToHsv(r: lhs.r, g: lhs.g, b: lhs.b).h)
            let rhsRank = huePreferRank(rgbToHsv(r: rhs.r, g: rhs.g, b: rhs.b).h)
            if lhsRank != rhsRank { return lhsRank < rhsRank }
            if lhs.count != rhs.count { return lhs.count > rhs.count }
            let lhsSat = saturation(lhs)
            let rhsSat = saturation(rhs)
            if lhsSat != rhsSat { return lhsSat > rhsSat }
            return (lhs.r * 1_000_000 + lhs.g * 1_000 + lhs.b) < (rhs.r * 1_000_000 + rhs.g * 1_000 + rhs.b)
        }.first ?? ColorCluster(r: 128, g: 128, b: 128, count: 1)

        var hsv = rgbToHsv(r: best.r, g: best.g, b: best.b)
        hsv.s = min(max(hsv.s, 0.6), 0.7)
        hsv.v = min(max(hsv.v, 0.8), 0.9)
        let rgb = hsvToRgb(h: hsv.h, s: hsv.s, v: hsv.v)
        let argb = (UInt32(0xFF) << 24) | (UInt32(rgb.r) << 16) | (UInt32(rgb.g) << 8) | UInt32(rgb.b)
        return Int32(bitPattern: argb)
    }

    private static func colorDistance(_ p1: PixelColor, _ p2: ColorCluster) -> Double {
        let dr = Double(p1.r - p2.r)
        let dg = Double(p1.g - p2.g)
        let db = Double(p1.b - p2.b)
        return sqrt(dr * dr + dg * dg + db * db)
    }

    private static func isNearWhiteOrBlack(r: Int, g: Int, b: Int) -> Bool {
        (r > 240 && g > 240 && b > 240) || (r < 20 && g < 20 && b < 20)
    }

    private static func rgbToHsv(r: Int, g: Int, b: Int) -> (h: Float, s: Float, v: Float) {
        let rf = Float(r) / 255.0
        let gf = Float(g) / 255.0
        let bf = Float(b) / 255.0
        let mx = max(rf, max(gf, bf))
        let mn = min(rf, min(gf, bf))
        let delta = mx - mn

        let h: Float
        if delta == 0 {
            h = 0
        } else if mx == rf {
            h = 60.0 * (((gf - bf) / delta).truncatingRemainder(dividingBy: 6.0))
        } else if mx == gf {
            h = 60.0 * (((bf - rf) / delta) + 2.0)
        } else {
            h = 60.0 * (((rf - gf) / delta) + 4.0)
        }
        let normalizedH = h < 0 ? h + 360.0 : h
        let s: Float = mx == 0 ? 0 : delta / mx
        return (normalizedH, s, mx)
    }

    private static func hsvToRgb(h: Float, s: Float, v: Float) -> (r: Int, g: Int, b: Int) {
        let c = v * s
        let x = c * (1.0 - abs((h / 60.0).truncatingRemainder(dividingBy: 2.0) - 1.0))
        let m = v - c
        let (rf, gf, bf): (Float, Float, Float)
        switch h {
        case 0..<60: (rf, gf, bf) = (c, x, 0)
        case 60..<120: (rf, gf, bf) = (x, c, 0)
        case 120..<180: (rf, gf, bf) = (0, c, x)
        case 180..<240: (rf, gf, bf) = (0, x, c)
        case 240..<300: (rf, gf, bf) = (x, 0, c)
        default: (rf, gf, bf) = (c, 0, x)
        }
        return (
            r: min(255, max(0, Int((rf + m) * 255.0))),
            g: min(255, max(0, Int((gf + m) * 255.0))),
            b: min(255, max(0, Int((bf + m) * 255.0)))
        )
    }
}
