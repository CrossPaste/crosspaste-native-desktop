namespace CrossPaste.Core;

/// <summary>
/// 1:1 C# port of Kotlin <c>DesktopIconColorExtractor.kt</c> and macOS <c>IconColorExtractor.swift</c>:
/// extracts a deterministic dominant header background color from a source application icon using
/// K-means++ clustering, modern hue weighting, hue preference ranking, and HSV background enhancement.
/// </summary>
public static class IconColorExtractor
{
    private readonly record struct PixelColor(int R, int G, int B);

    private struct ColorCluster
    {
        public int R;
        public int G;
        public int B;
        public int Count;

        public ColorCluster(int r, int g, int b, int count)
        {
            R = r;
            G = g;
            B = b;
            Count = count;
        }
    }

    private struct SeededRng
    {
        private ulong _state;

        public SeededRng(int seed)
        {
            _state = unchecked((ulong)(long)seed) ^ 0x5DEECE66DUL;
            if (_state == 0)
            {
                _state = 0x9E37_79B9_7F4A_7C15UL;
            }
        }

        public double NextDouble()
        {
            _state = unchecked(_state + 0x9E37_79B9_7F4A_7C15UL);
            var z = _state;
            z = unchecked((z ^ (z >> 30)) * 0xBF58_476D_1CE4_E5B9UL);
            z = unchecked((z ^ (z >> 27)) * 0x94D0_49BB_1331_11EBUL);
            z ^= z >> 31;
            return (z >> 11) / (double)(1UL << 53);
        }
    }

    /// <summary>
    /// Extracts the dominant header background ARGB color from a tightly packed 4-byte-per-pixel
    /// image buffer (top-down row order).
    /// </summary>
    public static uint? ExtractDominantColorArgb(
        ReadOnlySpan<byte> pixels,
        int width,
        int height,
        bool isBgra = true,
        bool isPremultiplied = true)
    {
        if (width <= 0 || height <= 0 || pixels.Length < width * height * 4)
        {
            return null;
        }

        var sampled = new List<PixelColor>();
        var sampleStep = Math.Max(1, Math.Min(width, height) / 50);
        var bytesPerRow = width * 4;

        for (var x = 0; x < width; x += sampleStep)
        {
            for (var y = 0; y < height; y += sampleStep)
            {
                var offset = y * bytesPerRow + x * 4;
                var a = (int)pixels[offset + 3];
                if (a < 128)
                {
                    continue;
                }

                int rawR, rawG, rawB;
                if (isBgra)
                {
                    rawB = pixels[offset];
                    rawG = pixels[offset + 1];
                    rawR = pixels[offset + 2];
                }
                else
                {
                    rawR = pixels[offset];
                    rawG = pixels[offset + 1];
                    rawB = pixels[offset + 2];
                }

                int r, g, b;
                if (isPremultiplied)
                {
                    r = Math.Min(255, rawR * 255 / Math.Max(1, a));
                    g = Math.Min(255, rawG * 255 / Math.Max(1, a));
                    b = Math.Min(255, rawB * 255 / Math.Max(1, a));
                }
                else
                {
                    r = rawR;
                    g = rawG;
                    b = rawB;
                }

                if (!IsNearWhiteOrBlack(r, g, b))
                {
                    var hsv = RgbToHsv(r, g, b);
                    var brightness = (r + g + b) / 3;
                    if (brightness is >= 40 and <= 230 && hsv.S >= 0.2f)
                    {
                        sampled.Add(new PixelColor(r, g, b));
                    }
                }
            }
        }

        var clusters = ExtractColorsWithKMeans(sampled, clusterCount: 5);
        return SelectBestBackgroundColorArgb(clusters);
    }

    private static List<ColorCluster> ExtractColorsWithKMeans(List<PixelColor> pixels, int clusterCount)
    {
        if (pixels.Count == 0)
        {
            return new List<ColorCluster> { new(128, 128, 128, 1) };
        }

        var initial = KMeansPlusPlus(pixels, Math.Min(clusterCount, pixels.Count));
        var finalClusters = PerformStableKMeans(pixels, initial);

        var weighted = new List<ColorCluster>(finalClusters.Count);
        foreach (var cluster in finalClusters)
        {
            var hsv = RgbToHsv(cluster.R, cluster.G, cluster.B);
            var weight = ModernColorWeight(hsv.H);
            weighted.Add(new ColorCluster(cluster.R, cluster.G, cluster.B, (int)(cluster.Count * weight)));
        }

        weighted.Sort(static (a, b) => b.Count.CompareTo(a.Count));
        return weighted;
    }

    private static List<ColorCluster> KMeansPlusPlus(List<PixelColor> pixels, int k)
    {
        var clusters = new List<ColorCluster>(k);
        var seed = 0;
        foreach (var pixel in pixels)
        {
            seed ^= pixel.R * 31 + pixel.G * 37 + pixel.B * 41;
        }
        var rng = new SeededRng(seed);

        var sortedByBrightness = new List<PixelColor>(pixels);
        sortedByBrightness.Sort(static (a, b) =>
            ((a.R + a.G + a.B) / 3).CompareTo((b.R + b.G + b.B) / 3));
        var first = sortedByBrightness[sortedByBrightness.Count / 2];
        clusters.Add(new ColorCluster(first.R, first.G, first.B, 0));

        if (k > 1)
        {
            var distances = new double[pixels.Count];
            for (var c = 1; c < k; c++)
            {
                for (var i = 0; i < pixels.Count; i++)
                {
                    var minDist = double.MaxValue;
                    for (var j = 0; j < clusters.Count; j++)
                    {
                        var d = ColorDistance(pixels[i], clusters[j]);
                        if (d < minDist)
                        {
                            minDist = d;
                        }
                    }
                    distances[i] = minDist;
                }

                var selectedIndex = WeightedSelection(distances, ref rng);
                var selected = pixels[selectedIndex];
                clusters.Add(new ColorCluster(selected.R, selected.G, selected.B, 0));
            }
        }

        return clusters;
    }

    private static int WeightedSelection(double[] weights, ref SeededRng rng)
    {
        var total = 0.0;
        for (var i = 0; i < weights.Length; i++)
        {
            total += weights[i];
        }

        if (total <= 0.0)
        {
            return 0;
        }

        var target = rng.NextDouble() * total;
        var cumulative = 0.0;
        for (var i = 0; i < weights.Length; i++)
        {
            cumulative += weights[i];
            if (target <= cumulative)
            {
                return i;
            }
        }

        return Math.Max(0, weights.Length - 1);
    }

    private static List<ColorCluster> PerformStableKMeans(
        List<PixelColor> pixels,
        List<ColorCluster> initialClusters)
    {
        var clusters = new ColorCluster[initialClusters.Count];
        initialClusters.CopyTo(clusters);

        const int maxIterations = 30;
        const double convergenceThreshold = 0.01;
        var sums = new ColorCluster[clusters.Length];

        for (var iter = 0; iter < maxIterations; iter++)
        {
            Array.Clear(sums);
            foreach (var pixel in pixels)
            {
                var nearestIndex = 0;
                var nearestDist = double.MaxValue;
                for (var i = 0; i < clusters.Length; i++)
                {
                    var dist = ColorDistance(pixel, clusters[i]);
                    if (dist < nearestDist)
                    {
                        nearestDist = dist;
                        nearestIndex = i;
                    }
                }

                sums[nearestIndex].R += pixel.R;
                sums[nearestIndex].G += pixel.G;
                sums[nearestIndex].B += pixel.B;
                sums[nearestIndex].Count++;
            }

            var totalMovement = 0.0;
            for (var i = 0; i < clusters.Length; i++)
            {
                if (sums[i].Count > 0)
                {
                    var old = clusters[i];
                    var newR = sums[i].R / sums[i].Count;
                    var newG = sums[i].G / sums[i].Count;
                    var newB = sums[i].B / sums[i].Count;
                    var dr = (double)(old.R - newR);
                    var dg = (double)(old.G - newG);
                    var db = (double)(old.B - newB);
                    totalMovement += Math.Sqrt(dr * dr + dg * dg + db * db);
                    clusters[i] = new ColorCluster(newR, newG, newB, sums[i].Count);
                }
                else
                {
                    clusters[i].Count = 0;
                }
            }

            if (totalMovement < convergenceThreshold)
            {
                break;
            }
        }

        var list = new List<ColorCluster>(clusters);
        list.Sort(static (a, b) => b.Count.CompareTo(a.Count));
        return list;
    }

    private static float ModernColorWeight(float hue) => hue switch
    {
        >= 220f and <= 260f => 1.3f,
        >= 180f and < 220f => 1.25f,
        > 260f and <= 300f => 1.25f,
        >= 10f and <= 30f => 1.2f,
        >= 140f and < 180f => 1.2f,
        > 300f and <= 340f => 1.2f,
        >= 80f and < 140f => 1.1f,
        (>= 0f and < 10f) or (> 340f and <= 360f) => 1.1f,
        >= 40f and < 80f => 0.9f,
        _ => 1.0f,
    };

    private static int HuePreferRank(float h)
    {
        if (h is >= 200f and <= 260f) return 1; // Blue
        if (h is >= 80f and <= 160f) return 2;  // Green
        if (h <= 40f || h >= 320f) return 3;    // Red
        if (h is > 40f and < 80f) return 4;     // Yellow
        return 5;
    }

    private static float Saturation(ColorCluster c)
    {
        var mx = (float)Math.Max(c.R, Math.Max(c.G, c.B));
        var mn = (float)Math.Min(c.R, Math.Min(c.G, c.B));
        return mx == 0f ? 0f : (mx - mn) / mx;
    }

    private static uint SelectBestBackgroundColorArgb(List<ColorCluster> clusters)
    {
        var filtered = new List<ColorCluster>();
        foreach (var c in clusters)
        {
            var brightness = (c.R + c.G + c.B) / 3;
            if (brightness is >= 60 and <= 200)
            {
                filtered.Add(c);
            }
        }

        var candidates = filtered.Count > 0 ? filtered : clusters;
        candidates.Sort(static (lhs, rhs) =>
        {
            var lhsRank = HuePreferRank(RgbToHsv(lhs.R, lhs.G, lhs.B).H);
            var rhsRank = HuePreferRank(RgbToHsv(rhs.R, rhs.G, rhs.B).H);
            if (lhsRank != rhsRank) return lhsRank.CompareTo(rhsRank);
            if (lhs.Count != rhs.Count) return rhs.Count.CompareTo(lhs.Count);
            var lhsSat = Saturation(lhs);
            var rhsSat = Saturation(rhs);
            if (lhsSat != rhsSat) return rhsSat.CompareTo(lhsSat);
            var lhsKey = lhs.R * 1_000_000 + lhs.G * 1_000 + lhs.B;
            var rhsKey = rhs.R * 1_000_000 + rhs.G * 1_000 + rhs.B;
            return lhsKey.CompareTo(rhsKey);
        });

        var best = candidates.Count > 0 ? candidates[0] : new ColorCluster(128, 128, 128, 1);
        var (h, s, v) = RgbToHsv(best.R, best.G, best.B);
        s = Math.Clamp(s, 0.6f, 0.7f);
        v = Math.Clamp(v, 0.8f, 0.9f);
        var (r, g, b) = HsvToRgb(h, s, v);
        return (0xFFu << 24) | ((uint)r << 16) | ((uint)g << 8) | (uint)b;
    }

    private static double ColorDistance(PixelColor p1, ColorCluster p2)
    {
        var dr = (double)(p1.R - p2.R);
        var dg = (double)(p1.G - p2.G);
        var db = (double)(p1.B - p2.B);
        return Math.Sqrt(dr * dr + dg * dg + db * db);
    }

    private static bool IsNearWhiteOrBlack(int r, int g, int b) =>
        (r > 240 && g > 240 && b > 240) || (r < 20 && g < 20 && b < 20);

    private static (float H, float S, float V) RgbToHsv(int r, int g, int b)
    {
        var rf = r / 255f;
        var gf = g / 255f;
        var bf = b / 255f;
        var mx = MathF.Max(rf, MathF.Max(gf, bf));
        var mn = MathF.Min(rf, MathF.Min(gf, bf));
        var delta = mx - mn;

        float h;
        if (delta == 0f)
        {
            h = 0f;
        }
        else if (mx == rf)
        {
            h = 60f * (((gf - bf) / delta) % 6f);
        }
        else if (mx == gf)
        {
            h = 60f * (((bf - rf) / delta) + 2f);
        }
        else
        {
            h = 60f * (((rf - gf) / delta) + 4f);
        }

        if (h < 0f)
        {
            h += 360f;
        }

        var s = mx == 0f ? 0f : delta / mx;
        return (h, s, mx);
    }

    private static (int R, int G, int B) HsvToRgb(float h, float s, float v)
    {
        var c = v * s;
        var x = c * (1f - MathF.Abs(((h / 60f) % 2f) - 1f));
        var m = v - c;
        var (rf, gf, bf) = h switch
        {
            >= 0f and < 60f => (c, x, 0f),
            >= 60f and < 120f => (x, c, 0f),
            >= 120f and < 180f => (0f, c, x),
            >= 180f and < 240f => (0f, x, c),
            >= 240f and < 300f => (x, 0f, c),
            _ => (c, 0f, x),
        };

        return (
            Math.Clamp((int)((rf + m) * 255f), 0, 255),
            Math.Clamp((int)((gf + m) * 255f), 0, 255),
            Math.Clamp((int)((bf + m) * 255f), 0, 255));
    }
}
