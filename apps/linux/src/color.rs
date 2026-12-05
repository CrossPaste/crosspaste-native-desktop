//! ARGB color utilities, WCAG 2.0 contrast calculation (`ColorAccessibility.kt`),
//! and deterministic K-means source app icon color extraction (`DesktopIconColorExtractor.kt`).

use std::cmp::Ordering;

/// Packed 8-bit channel sRGB color (`0xAARRGGBB`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArgbColor {
    pub a: u8,
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// Foreground text color plus optional high-contrast backdrop pill for labels painted over a
/// color swatch (including translucent colors over a two-tone checkerboard).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckerboardTextStyle {
    pub text: ArgbColor,
    pub backdrop_pill: Option<ArgbColor>,
}

impl ArgbColor {
    pub const BLACK: Self = Self::from_u32(0xFF00_0000);
    pub const WHITE: Self = Self::from_u32(0xFFFF_FFFF);

    pub const fn new(a: u8, r: u8, g: u8, b: u8) -> Self {
        Self { a, r, g, b }
    }

    pub const fn from_u32(argb: u32) -> Self {
        Self {
            a: ((argb >> 24) & 0xFF) as u8,
            r: ((argb >> 16) & 0xFF) as u8,
            g: ((argb >> 8) & 0xFF) as u8,
            b: (argb & 0xFF) as u8,
        }
    }

    pub const fn from_argb_i32(argb: i32) -> Self {
        Self::from_u32(argb as u32)
    }

    pub const fn from_argb_i64(argb: i64) -> Self {
        Self::from_u32((argb as u64 & 0xFFFF_FFFF) as u32)
    }

    pub const fn to_u32(self) -> u32 {
        ((self.a as u32) << 24) | ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    pub const fn to_argb_i32(self) -> i32 {
        self.to_u32() as i32
    }

    /// Converts RGB channels to `(hue_deg: 0..360, saturation: 0..=1, value: 0..=1)`.
    pub fn to_hsv(self) -> (f64, f64, f64) {
        let [h, s, v] = rgb_to_hsv(i32::from(self.r), i32::from(self.g), i32::from(self.b));
        (f64::from(h), f64::from(s), f64::from(v))
    }

    /// Constructs a color from HSV (`h: 0..360`, `s: 0..=1`, `v: 0..=1`) and 8-bit alpha.
    pub fn from_hsv(h: f64, s: f64, v: f64, a: u8) -> Self {
        let h_norm = h.rem_euclid(360.0) as f32;
        let [r, g, b] = hsv_to_rgb(h_norm, s.clamp(0.0, 1.0) as f32, v.clamp(0.0, 1.0) as f32);
        Self::new(a, r, g, b)
    }

    /// Parses `#RRGGBB`, `#RRGGBBAA`, `#RGB`, or `#RGBA` (with optional leading `#`) into an
    /// [`ArgbColor`], matching macOS `ColorFormatting.parseHexColor` and Kotlin `PasteColor`.
    pub fn parse_hex(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(Self::new(0xFF, r, g, b))
            }
            4 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
                Some(Self::new(a, r, g, b))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self::new(0xFF, r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Self::new(a, r, g, b))
            }
            _ => None,
        }
    }

    pub fn with_alpha(self, alpha: f32) -> Self {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self { a, ..self }
    }

    /// Formats as `#RRGGBB` when opaque or `#AARRGGBB` when translucent (legacy compact helper).
    pub fn to_hex_string(self) -> String {
        if self.a == 0xFF {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            format!("#{:02X}{:02X}{:02X}{:02X}", self.a, self.r, self.g, self.b)
        }
    }

    /// Formats as `#RRGGBBAA` uppercase matching Kotlin `PasteColor.toHexString()`.
    pub fn to_rrggbbaa_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
    }

    /// Formats a CSS `rgba(...)` value suitable for GTK CSS providers.
    pub fn to_css_rgba(self) -> String {
        let alpha = f64::from(self.a) / 255.0;
        format!("rgba({}, {}, {}, {:.3})", self.r, self.g, self.b, alpha)
    }

    /// Alpha-composites `self` (foreground) over `background`, matching Compose `Color.compositeOver`.
    pub fn composite_over(self, background: Self) -> Self {
        let sa = f64::from(self.a) / 255.0;
        if sa >= 1.0 {
            return self;
        }
        if sa <= 0.0 {
            return background;
        }
        let da = f64::from(background.a) / 255.0;
        let out_a = sa + da * (1.0 - sa);
        if out_a <= 0.0 {
            return Self::new(0, 0, 0, 0);
        }
        let blend = |sc: u8, dc: u8| -> u8 {
            let s = f64::from(sc) / 255.0;
            let d = f64::from(dc) / 255.0;
            let c = (s * sa + d * da * (1.0 - sa)) / out_a;
            (c.clamp(0.0, 1.0) * 255.0).round() as u8
        };
        Self::new(
            (out_a.clamp(0.0, 1.0) * 255.0).round() as u8,
            blend(self.r, background.r),
            blend(self.g, background.g),
            blend(self.b, background.b),
        )
    }

    /// Interpolates two sRGB ARGB colors in the Oklab color space, matching Jetpack Compose's
    /// `androidx.compose.ui.graphics.lerp(start, stop, fraction)` and macOS/Windows `TagChipPalette.lerpArgb`.
    pub fn lerp_oklab(self, stop: Self, fraction: f64) -> Self {
        fn srgb_to_linear(channel: f64) -> f64 {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        }
        fn linear_to_srgb(channel: f64) -> f64 {
            let clamped = channel.clamp(0.0, 1.0);
            if clamped <= 0.0031308 {
                12.92 * clamped
            } else {
                1.055 * clamped.powf(1.0 / 2.4) - 0.055
            }
        }
        fn srgb_to_oklab(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
            let lr = srgb_to_linear(r);
            let lg = srgb_to_linear(g);
            let lb = srgb_to_linear(b);

            let l = 0.412_221_470_8 * lr + 0.536_332_536_3 * lg + 0.051_445_992_9 * lb;
            let m = 0.211_903_498_2 * lr + 0.680_699_545_1 * lg + 0.107_396_956_6 * lb;
            let s = 0.088_302_461_9 * lr + 0.281_718_837_6 * lg + 0.629_978_700_5 * lb;

            let l_cube = l.cbrt();
            let m_cube = m.cbrt();
            let s_cube = s.cbrt();

            let ok_l =
                0.210_454_255_3 * l_cube + 0.793_617_785_0 * m_cube - 0.004_072_046_8 * s_cube;
            let ok_a =
                1.977_998_495_1 * l_cube - 2.428_592_205_0 * m_cube + 0.450_593_709_9 * s_cube;
            let ok_b =
                0.025_904_037_1 * l_cube + 0.782_771_766_2 * m_cube - 0.808_675_766_0 * s_cube;
            (ok_l, ok_a, ok_b)
        }
        fn oklab_to_srgb(l: f64, a: f64, b: f64) -> (f64, f64, f64) {
            let l_cube = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
            let m_cube = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
            let s_cube = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;

            let l_lin = l_cube * l_cube * l_cube;
            let m_lin = m_cube * m_cube * m_cube;
            let s_lin = s_cube * s_cube * s_cube;

            let lr = 4.076_741_662_1 * l_lin - 3.307_711_591_3 * m_lin + 0.230_969_929_2 * s_lin;
            let lg = -1.268_438_004_6 * l_lin + 2.609_757_401_1 * m_lin - 0.341_319_396_5 * s_lin;
            let lb = -0.004_196_086_3 * l_lin - 0.703_418_614_7 * m_lin + 1.707_614_701_0 * s_lin;
            (linear_to_srgb(lr), linear_to_srgb(lg), linear_to_srgb(lb))
        }

        let t = fraction.clamp(0.0, 1.0);
        let sa = f64::from(self.a) / 255.0;
        let ea = f64::from(stop.a) / 255.0;

        let (sl, sa_lab, sb_lab) = srgb_to_oklab(
            f64::from(self.r) / 255.0,
            f64::from(self.g) / 255.0,
            f64::from(self.b) / 255.0,
        );
        let (el, ea_lab, eb_lab) = srgb_to_oklab(
            f64::from(stop.r) / 255.0,
            f64::from(stop.g) / 255.0,
            f64::from(stop.b) / 255.0,
        );

        let (r, g, b) = oklab_to_srgb(
            sl + (el - sl) * t,
            sa_lab + (ea_lab - sa_lab) * t,
            sb_lab + (eb_lab - sb_lab) * t,
        );
        let alpha = sa + (ea - sa) * t;

        Self::new(
            (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            (r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (b.clamp(0.0, 1.0) * 255.0).round() as u8,
        )
    }

    /// Relative sRGB luminance matching WCAG 2.0 / Compose `Color.luminance()`.
    pub fn luminance(self) -> f32 {
        fn linearize(channel: u8) -> f64 {
            let c = f64::from(channel) / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        (0.2126 * linearize(self.r) + 0.7152 * linearize(self.g) + 0.0722 * linearize(self.b))
            as f32
    }

    /// Returns `true` when luminance is below `0.5` (matching `ColorAccessibility.isDarkColor`).
    pub fn is_dark(self) -> bool {
        self.luminance() < 0.5
    }

    /// WCAG 2.0 contrast ratio between two colors (`1.0..=21.0`).
    pub fn contrast_ratio(self, other: Self) -> f32 {
        let l1 = self.luminance();
        let l2 = other.luminance();
        let brightest = l1.max(l2);
        let darkest = l1.min(l2);
        (brightest + 0.05) / (darkest + 0.05)
    }

    /// Returns the best readable foreground text color on `self`, matching
    /// Kotlin `ColorAccessibility.getBestTextColor()`.
    pub fn best_text_color(self) -> Self {
        let bg_lum = self.luminance();
        let base = if bg_lum > 0.5 {
            Self::BLACK
        } else {
            Self::WHITE
        };

        if (0.4..=0.6).contains(&bg_lum) {
            let contrast_black = self.contrast_ratio(Self::BLACK);
            let contrast_white = self.contrast_ratio(Self::WHITE);
            const MIN_CONTRAST: f32 = 4.5;
            return if contrast_black >= MIN_CONTRAST && contrast_white >= MIN_CONTRAST {
                if contrast_black > contrast_white {
                    Self::BLACK
                } else {
                    Self::WHITE
                }
            } else if contrast_black >= MIN_CONTRAST {
                Self::BLACK
            } else if contrast_white >= MIN_CONTRAST {
                Self::WHITE
            } else if bg_lum > 0.5 {
                Self::from_u32(0xFF1A_1A1A)
            } else {
                Self::from_u32(0xFFF5_F5F5)
            };
        }

        base
    }

    /// Resolves a readable foreground text color (and optional backdrop pill) for labels painted
    /// over `self` on a two-tone checkerboard (`light_tile` / `dark_tile`), matching macOS and
    /// Windows `CardColorAccessibility.resolveCheckerboardTextStyle`.
    pub fn resolve_checkerboard_text_style(
        self,
        light_tile: Self,
        dark_tile: Self,
    ) -> CheckerboardTextStyle {
        const MIN_CONTRAST: f32 = 4.5;
        if self.a == 0xFF {
            return CheckerboardTextStyle {
                text: self.best_text_color(),
                backdrop_pill: None,
            };
        }

        let over_light = self.composite_over(light_tile);
        let over_dark = self.composite_over(dark_tile);

        let min_black = over_light
            .contrast_ratio(Self::BLACK)
            .min(over_dark.contrast_ratio(Self::BLACK));
        let min_white = over_light
            .contrast_ratio(Self::WHITE)
            .min(over_dark.contrast_ratio(Self::WHITE));

        let (text, worst_contrast) = if min_black >= min_white {
            (Self::BLACK, min_black)
        } else {
            (Self::WHITE, min_white)
        };

        let backdrop_pill = if worst_contrast < MIN_CONTRAST {
            if text == Self::WHITE {
                Some(Self::new(0xB0, 0x00, 0x00, 0x00))
            } else {
                Some(Self::new(0xCC, 0xFF, 0xFF, 0xFF))
            }
        } else {
            None
        };

        CheckerboardTextStyle {
            text,
            backdrop_pill,
        }
    }
}

pub fn format_argb_hex(argb: i32) -> String {
    ArgbColor::from_argb_i32(argb).to_hex_string()
}

pub fn format_css_u32(argb: u32) -> String {
    ArgbColor::from_u32(argb).to_css_rgba()
}

// ============================================================================
// Dominant Icon Color Extraction (1:1 port of Kotlin DesktopIconColorExtractor)
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct PixelColor {
    r: i32,
    g: i32,
    b: i32,
}

#[derive(Debug, Clone, Copy)]
struct ColorCluster {
    r: i32,
    g: i32,
    b: i32,
    count: i32,
}

/// Extracts an adaptive dominant header background color from encoded image bytes (PNG/JPEG/etc.),
/// matching Kotlin `DesktopIconColorExtractor.extractColorFromBytes`.
pub fn extract_dominant_icon_color_from_bytes(bytes: &[u8]) -> Option<ArgbColor> {
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(extract_dominant_icon_color_from_rgba(
        rgba.as_raw(),
        width as usize,
        height as usize,
    ))
}

/// Extracts an adaptive dominant header background color from tightly packed RGBA8888 pixels.
pub fn extract_dominant_icon_color_from_rgba(
    rgba: &[u8],
    width: usize,
    height: usize,
) -> ArgbColor {
    let clusters = extract_colors_with_kmeans(rgba, width, height, 5);
    select_best_background_color(&clusters)
}

fn rgb_to_hsv(r: i32, g: i32, b: i32) -> [f32; 3] {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let mut h = if delta == 0.0 {
        0.0
    } else if (max - rf).abs() < f32::EPSILON {
        ((gf - bf) / delta) % 6.0
    } else if (max - gf).abs() < f32::EPSILON {
        (bf - rf) / delta + 2.0
    } else {
        (rf - gf) / delta + 4.0
    } * 60.0;

    if h < 0.0 {
        h += 360.0;
    }
    let s = if max == 0.0 { 0.0 } else { delta / max };
    [h, s, max]
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r + m) * 255.0).clamp(0.0, 255.0) as u8,
        ((g + m) * 255.0).clamp(0.0, 255.0) as u8,
        ((b + m) * 255.0).clamp(0.0, 255.0) as u8,
    ]
}

fn is_near_white_or_black(r: i32, g: i32, b: i32) -> bool {
    let brightness = (r + g + b) / 3;
    !(30..=225).contains(&brightness)
}

fn color_distance(p: PixelColor, c: ColorCluster) -> f64 {
    let dr = f64::from(p.r - c.r);
    let dg = f64::from(p.g - c.g);
    let db = f64::from(p.b - c.b);
    (dr * dr + dg * dg + db * db).sqrt()
}

/// Small deterministic PRNG seeded from the pixel hash so K-means++ initialization is reproducible.
struct DeterministicRng(u64);

impl DeterministicRng {
    fn new(seed: i32) -> Self {
        let s = (seed as u64) ^ 0x9E37_79B9_7F4A_7C15;
        Self(if s == 0 { 0xCAFE_BABE } else { s })
    }

    fn next_f64(&mut self) -> f64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        let bits = x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
        (bits as f64) * (1.0 / ((1u64 << 53) as f64))
    }
}

fn extract_colors_with_kmeans(
    rgba: &[u8],
    width: usize,
    height: usize,
    cluster_count: usize,
) -> Vec<ColorCluster> {
    let mut pixels = Vec::new();
    let sample_step = (width.min(height) / 50).max(1);

    let mut x = 0;
    while x < width {
        let mut y = 0;
        while y < height {
            let offset = (y * width + x) * 4;
            if offset + 3 < rgba.len() {
                let r = i32::from(rgba[offset]);
                let g = i32::from(rgba[offset + 1]);
                let b = i32::from(rgba[offset + 2]);
                let a = rgba[offset + 3];
                if a >= 128 && !is_near_white_or_black(r, g, b) {
                    let brightness = (r + g + b) / 3;
                    let hsv = rgb_to_hsv(r, g, b);
                    if (40..=230).contains(&brightness) && hsv[1] >= 0.2 {
                        pixels.push(PixelColor { r, g, b });
                    }
                }
            }
            y += sample_step;
        }
        x += sample_step;
    }

    if pixels.is_empty() {
        return vec![ColorCluster {
            r: 128,
            g: 128,
            b: 128,
            count: 1,
        }];
    }

    let initial = kmeans_plus_plus(&pixels, cluster_count.min(pixels.len()));
    let final_clusters = perform_stable_kmeans(&pixels, &initial);

    let mut weighted: Vec<ColorCluster> = final_clusters
        .into_iter()
        .map(|cluster| {
            let hsv = rgb_to_hsv(cluster.r, cluster.g, cluster.b);
            let weight = modern_color_weight(hsv[0]);
            ColorCluster {
                count: (cluster.count as f32 * weight) as i32,
                ..cluster
            }
        })
        .collect();
    weighted.sort_by_key(|a| std::cmp::Reverse(a.count));
    weighted
}

fn kmeans_plus_plus(pixels: &[PixelColor], k: usize) -> Vec<ColorCluster> {
    let mut clusters = Vec::with_capacity(k);
    let seed = pixels.iter().fold(0i32, |acc, p| {
        acc ^ p
            .r
            .wrapping_mul(31)
            .wrapping_add(p.g.wrapping_mul(37))
            .wrapping_add(p.b.wrapping_mul(41))
    });
    let mut rng = DeterministicRng::new(seed);

    let mut sorted = pixels.to_vec();
    sorted.sort_by_key(|p| (p.r + p.g + p.b) / 3);
    let first = sorted[sorted.len() / 2];
    clusters.push(ColorCluster {
        r: first.r,
        g: first.g,
        b: first.b,
        count: 0,
    });

    for _ in 1..k {
        let distances: Vec<f64> = pixels
            .iter()
            .map(|p| {
                clusters
                    .iter()
                    .map(|c| color_distance(*p, *c))
                    .fold(f64::INFINITY, f64::min)
            })
            .collect();
        let total: f64 = distances.iter().sum();
        let chosen_idx = if total <= 0.0 {
            0
        } else {
            let target = rng.next_f64() * total;
            let mut acc = 0.0;
            let mut found = distances.len() - 1;
            for (idx, d) in distances.iter().enumerate() {
                acc += d;
                if target <= acc {
                    found = idx;
                    break;
                }
            }
            found
        };
        let chosen = pixels[chosen_idx];
        clusters.push(ColorCluster {
            r: chosen.r,
            g: chosen.g,
            b: chosen.b,
            count: 0,
        });
    }

    clusters
}

fn perform_stable_kmeans(pixels: &[PixelColor], initial: &[ColorCluster]) -> Vec<ColorCluster> {
    let mut clusters = initial.to_vec();
    const MAX_ITERATIONS: usize = 30;
    const CONVERGENCE_THRESHOLD: f64 = 0.01;

    for _ in 0..MAX_ITERATIONS {
        for c in &mut clusters {
            c.count = 0;
        }
        let mut sums = vec![
            ColorCluster {
                r: 0,
                g: 0,
                b: 0,
                count: 0
            };
            clusters.len()
        ];

        for &pixel in pixels {
            let mut best_idx = 0;
            let mut best_dist = f64::INFINITY;
            for (i, c) in clusters.iter().enumerate() {
                let d = color_distance(pixel, *c);
                if d < best_dist {
                    best_dist = d;
                    best_idx = i;
                }
            }
            sums[best_idx].r += pixel.r;
            sums[best_idx].g += pixel.g;
            sums[best_idx].b += pixel.b;
            sums[best_idx].count += 1;
        }

        let mut total_movement = 0.0;
        for (i, sum) in sums.iter().enumerate() {
            if sum.count > 0 {
                let old = clusters[i];
                let nr = sum.r / sum.count;
                let ng = sum.g / sum.count;
                let nb = sum.b / sum.count;
                let dr = f64::from(old.r - nr);
                let dg = f64::from(old.g - ng);
                let db = f64::from(old.b - nb);
                total_movement += (dr * dr + dg * dg + db * db).sqrt();
                clusters[i] = ColorCluster {
                    r: nr,
                    g: ng,
                    b: nb,
                    count: sum.count,
                };
            }
        }

        if total_movement < CONVERGENCE_THRESHOLD {
            break;
        }
    }

    clusters.sort_by_key(|a| std::cmp::Reverse(a.count));
    clusters
}

fn modern_color_weight(hue: f32) -> f32 {
    if (220.0..=260.0).contains(&hue) {
        1.3
    } else if (180.0..=220.0).contains(&hue) || (260.0..=300.0).contains(&hue) {
        1.25
    } else if (10.0..=30.0).contains(&hue)
        || (140.0..=180.0).contains(&hue)
        || (300.0..=340.0).contains(&hue)
    {
        1.2
    } else if (80.0..=140.0).contains(&hue)
        || (0.0..=10.0).contains(&hue)
        || (340.0..=360.0).contains(&hue)
    {
        1.1
    } else if (40.0..=80.0).contains(&hue) {
        0.9
    } else {
        1.0
    }
}

fn hue_prefer_rank(h: f32) -> i32 {
    if (200.0..=260.0).contains(&h) {
        1
    } else if (80.0..=160.0).contains(&h) {
        2
    } else if (0.0..=40.0).contains(&h) || h >= 320.0 {
        3
    } else if (40.0..=80.0).contains(&h) {
        4
    } else {
        5
    }
}

fn cluster_saturation(c: ColorCluster) -> f32 {
    let max = c.r.max(c.g).max(c.b) as f32;
    let min = c.r.min(c.g).min(c.b) as f32;
    if max == 0.0 { 0.0 } else { (max - min) / max }
}

fn select_best_background_color(clusters: &[ColorCluster]) -> ArgbColor {
    let filtered: Vec<ColorCluster> = clusters
        .iter()
        .copied()
        .filter(|c| (60..=200).contains(&((c.r + c.g + c.b) / 3)))
        .collect();
    let mut candidates = if filtered.is_empty() {
        clusters.to_vec()
    } else {
        filtered
    };

    candidates.sort_by(|a, b| {
        let ha = hue_prefer_rank(rgb_to_hsv(a.r, a.g, a.b)[0]);
        let hb = hue_prefer_rank(rgb_to_hsv(b.r, b.g, b.b)[0]);
        ha.cmp(&hb)
            .then_with(|| b.count.cmp(&a.count))
            .then_with(|| {
                cluster_saturation(*b)
                    .partial_cmp(&cluster_saturation(*a))
                    .unwrap_or(Ordering::Equal)
            })
            .then_with(|| {
                let ka = a.r * 1_000_000 + a.g * 1_000 + a.b;
                let kb = b.r * 1_000_000 + b.g * 1_000 + b.b;
                ka.cmp(&kb)
            })
    });

    let best = candidates[0];
    enhance_color_for_background(best.r, best.g, best.b)
}

fn enhance_color_for_background(r: i32, g: i32, b: i32) -> ArgbColor {
    let mut hsv = rgb_to_hsv(r, g, b);
    hsv[1] = hsv[1].clamp(0.6, 0.7);
    hsv[2] = hsv[2].clamp(0.8, 0.9);
    let [nr, ng, nb] = hsv_to_rgb(hsv[0], hsv[1], hsv[2]);
    ArgbColor::new(0xFF, nr, ng, nb)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_opaque_color_as_rrggbb_and_rrggbbaa() {
        let opaque_blue = 0xFF1A_2B3Cu32 as i32;
        assert_eq!(format_argb_hex(opaque_blue), "#1A2B3C");
        let c = ArgbColor::from_argb_i32(opaque_blue);
        assert_eq!(c.to_rrggbbaa_hex(), "#1A2B3CFF");
        assert_eq!(c.to_css_rgba(), "rgba(26, 43, 60, 1.000)");
    }

    #[test]
    fn formats_translucent_color_as_aarrggbb_and_rrggbbaa() {
        let semi_red = 0x80FF_0010u32 as i32;
        assert_eq!(format_argb_hex(semi_red), "#80FF0010");
        assert_eq!(
            ArgbColor::from_argb_i32(semi_red).to_rrggbbaa_hex(),
            "#FF001080"
        );
    }

    #[test]
    fn wcag_best_text_color_picks_high_contrast_ink() {
        assert_eq!(ArgbColor::WHITE.best_text_color(), ArgbColor::BLACK);
        assert_eq!(ArgbColor::BLACK.best_text_color(), ArgbColor::WHITE);
        // Dark blue header -> white ink
        assert_eq!(
            ArgbColor::from_u32(0xFF2C_5F9A).best_text_color(),
            ArgbColor::WHITE
        );
        // Light pastel yellow header -> black ink
        assert_eq!(
            ArgbColor::from_u32(0xFFFB_EF92).best_text_color(),
            ArgbColor::BLACK
        );
    }

    #[test]
    fn composite_over_blends_translucent_foreground_onto_background() {
        let half_black = ArgbColor::new(0x80, 0, 0, 0);
        let over_white = half_black.composite_over(ArgbColor::WHITE);
        assert_eq!(over_white.a, 0xFF);
        assert!((126..=129).contains(&over_white.r));
    }

    #[test]
    fn extracts_dominant_blue_color_deterministically() {
        // 16x16 saturated blue icon
        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..(16 * 16) {
            rgba.extend_from_slice(&[40, 110, 220, 255]);
        }
        let color1 = extract_dominant_icon_color_from_rgba(&rgba, 16, 16);
        let color2 = extract_dominant_icon_color_from_rgba(&rgba, 16, 16);
        assert_eq!(color1, color2);
        assert_eq!(color1.a, 0xFF);
        // Blue channel must dominate after HSV enhancement.
        assert!(color1.b > color1.r);
        assert!(color1.b > color1.g);
    }

    #[test]
    fn parse_hex_supports_3_4_6_8_digit_forms_and_rejects_invalid() {
        assert_eq!(
            ArgbColor::parse_hex("#1A2B3C"),
            Some(ArgbColor::new(0xFF, 0x1A, 0x2B, 0x3C))
        );
        assert_eq!(
            ArgbColor::parse_hex("1a2b3c80"),
            Some(ArgbColor::new(0x80, 0x1A, 0x2B, 0x3C))
        );
        assert_eq!(
            ArgbColor::parse_hex(" #F0A "),
            Some(ArgbColor::new(0xFF, 0xFF, 0x00, 0xAA))
        );
        assert_eq!(
            ArgbColor::parse_hex("#F0A8"),
            Some(ArgbColor::new(0x88, 0xFF, 0x00, 0xAA))
        );
        assert_eq!(ArgbColor::parse_hex(""), None);
        assert_eq!(ArgbColor::parse_hex("#12345"), None);
        assert_eq!(ArgbColor::parse_hex("#GGGGGG"), None);
        // Non-ASCII multi-byte inputs whose UTF-8 byte lengths are 3, 4, 6, or 8 must never panic.
        assert_eq!(ArgbColor::parse_hex("中"), None);
        assert_eq!(ArgbColor::parse_hex("#中"), None);
        assert_eq!(ArgbColor::parse_hex("😀"), None);
        assert_eq!(ArgbColor::parse_hex("中文"), None);
        assert_eq!(ArgbColor::parse_hex("😀😀"), None);
    }

    #[test]
    fn hsv_round_trips_primary_colors() {
        let orig = ArgbColor::new(0xC0, 0x35, 0x88, 0xFC);
        let (h, s, v) = orig.to_hsv();
        let back = ArgbColor::from_hsv(h, s, v, orig.a);
        assert_eq!(back.a, orig.a);
        assert!((i32::from(back.r) - i32::from(orig.r)).abs() <= 1);
        assert!((i32::from(back.g) - i32::from(orig.g)).abs() <= 1);
        assert!((i32::from(back.b) - i32::from(orig.b)).abs() <= 1);
    }

    #[test]
    fn checkerboard_text_style_picks_dark_ink_for_translucent_colors_on_light_checkerboard() {
        let light = ArgbColor::WHITE;
        let dark = ArgbColor::from_u32(0xFFE2_E2E2);

        // Very translucent dark color over bright checkerboard must use black text (never white).
        let faint_black = ArgbColor::new(0x20, 0x00, 0x00, 0x00);
        let style = faint_black.resolve_checkerboard_text_style(light, dark);
        assert_eq!(style.text, ArgbColor::BLACK);
        assert_eq!(style.backdrop_pill, None);

        // Mostly opaque dark color over checkerboard uses white text.
        let deep_navy = ArgbColor::new(0xE0, 0x10, 0x20, 0x40);
        let style = deep_navy.resolve_checkerboard_text_style(light, dark);
        assert_eq!(style.text, ArgbColor::WHITE);
        assert_eq!(style.backdrop_pill, None);

        // When checkerboard tiles span light and dark extremes (so black fails on dark tile
        // while white fails on light tile), a contrast backdrop pill is emitted.
        let translucent_mid = ArgbColor::new(0x40, 0x80, 0x80, 0x80);
        let style = translucent_mid
            .resolve_checkerboard_text_style(ArgbColor::WHITE, ArgbColor::from_u32(0xFF40_4040));
        assert!(style.backdrop_pill.is_some());
    }
}
