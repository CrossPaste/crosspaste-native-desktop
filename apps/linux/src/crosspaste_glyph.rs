//! 1:1 port of Kotlin `CrossPasteGlyph.kt`, macOS `CrossPasteGlyphMetrics`, and Windows
//! `CrossPasteGlyphSpec`: defines the self-tracing CrossPaste clipboard glyph strokes,
//! closed shoulder contour, cumulative arc length, Material standard
//! `cubic-bezier(0.4, 0.0, 0.2, 1.0)` trace easing curve, and 5-tap debug toggle window.

use std::sync::OnceLock;

/// Viewport width and height of `crosspaste_svg.svg`.
pub const VIEWPORT: f64 = 801.0;
/// Horizontal translation applied inside the 801×801 viewport.
pub const GLYPH_OFFSET_X: f64 = 143.0;
/// Vertical translation applied inside the 801×801 viewport.
pub const GLYPH_OFFSET_Y: f64 = 81.0;
/// Stroke width for the clipboard outline and top clip.
pub const OUTLINE_WIDTH: f64 = 44.0;
/// Stroke width for the three inner text lines.
pub const TEXT_LINE_WIDTH: f64 = 52.0;
/// Distance (in viewport units) over which the clip shoulder fades in.
pub const SHOULDER_FADE_LENGTH: f64 = 40.0;
/// Duration of the one-shot self-tracing animation in seconds (`1600 ms`).
pub const TRACE_DURATION_SECS: f64 = 1.6;

/// Number of logo clicks required within [`DEBUG_TAP_WINDOW_MS`] to toggle debug mode.
pub const DEBUG_TAP_REQUIRED_COUNT: u8 = 5;
/// Sliding window duration in milliseconds for the hidden 5-tap debug toggle.
pub const DEBUG_TAP_WINDOW_MS: u64 = 5_000;

const ARC_LENGTH_SAMPLES: usize = 64;

/// Pure 2D point in the glyph's 801×801 viewport coordinate space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphPoint {
    pub x: f64,
    pub y: f64,
}

impl GlyphPoint {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn lerp(self, other: Self, t: f64) -> Self {
        Self {
            x: self.x + (other.x - self.x) * t,
            y: self.y + (other.y - self.y) * t,
        }
    }

    pub fn distance_to(self, other: Self) -> f64 {
        (other.x - self.x).hypot(other.y - self.y)
    }
}

/// A single geometric segment (straight line or cubic Bézier curve) in a glyph path.
#[derive(Debug, Clone)]
pub enum GlyphSegment {
    Line {
        start: GlyphPoint,
        end: GlyphPoint,
        length: f64,
    },
    Cubic {
        start: GlyphPoint,
        c1: GlyphPoint,
        c2: GlyphPoint,
        end: GlyphPoint,
        length: f64,
        cumulative_lengths: Option<Box<[f64; ARC_LENGTH_SAMPLES + 1]>>,
    },
}

impl GlyphSegment {
    pub fn line(start: GlyphPoint, end: GlyphPoint) -> Self {
        Self::Line {
            start,
            end,
            length: start.distance_to(end),
        }
    }

    pub fn cubic(start: GlyphPoint, c1: GlyphPoint, c2: GlyphPoint, end: GlyphPoint) -> Self {
        let mut table = Box::new([0.0_f64; ARC_LENGTH_SAMPLES + 1]);
        let mut prev = start;
        let mut total = 0.0;
        for (i, slot) in table.iter_mut().enumerate().skip(1) {
            let t = i as f64 / ARC_LENGTH_SAMPLES as f64;
            let pt = evaluate_cubic(start, c1, c2, end, t);
            total += prev.distance_to(pt);
            *slot = total;
            prev = pt;
        }
        Self::Cubic {
            start,
            c1,
            c2,
            end,
            length: total,
            cumulative_lengths: Some(table),
        }
    }

    pub fn start(&self) -> GlyphPoint {
        match *self {
            Self::Line { start, .. } | Self::Cubic { start, .. } => start,
        }
    }

    pub fn end(&self) -> GlyphPoint {
        match *self {
            Self::Line { end, .. } | Self::Cubic { end, .. } => end,
        }
    }

    pub fn length(&self) -> f64 {
        match *self {
            Self::Line { length, .. } | Self::Cubic { length, .. } => length,
        }
    }

    /// Returns an exact sub-segment covering the first `target_length` viewport units of arc length.
    pub fn trim_to_length(&self, target_length: f64) -> Self {
        let len = self.length();
        if target_length <= 0.0 || len <= 0.0 {
            let s = self.start();
            return Self::line(s, s);
        }
        if target_length >= len {
            return self.clone();
        }

        match self {
            Self::Line { start, end, .. } => {
                let t = target_length / len;
                Self::line(*start, start.lerp(*end, t))
            }
            Self::Cubic {
                start,
                c1,
                c2,
                end,
                cumulative_lengths,
                ..
            } => {
                let t_param = match cumulative_lengths {
                    Some(table) => parameter_for_arc_length(table, target_length),
                    None => (target_length / len).clamp(0.0, 1.0),
                };
                // Exact De Casteljau subdivision of cubic Bézier over [0, t_param].
                let q0 = start.lerp(*c1, t_param);
                let q1 = c1.lerp(*c2, t_param);
                let q2 = c2.lerp(*end, t_param);
                let r0 = q0.lerp(q1, t_param);
                let r1 = q1.lerp(q2, t_param);
                let s0 = r0.lerp(r1, t_param);

                Self::Cubic {
                    start: *start,
                    c1: q0,
                    c2: r0,
                    end: s0,
                    length: target_length,
                    cumulative_lengths: None,
                }
            }
        }
    }
}

/// A single continuous open stroke of the CrossPaste clipboard glyph.
#[derive(Debug, Clone)]
pub struct GlyphStrokeSpec {
    pub start: GlyphPoint,
    pub segments: Vec<GlyphSegment>,
    pub stroke_width: f64,
    pub flat_cap_when_complete: bool,
    pub length: f64,
}

impl GlyphStrokeSpec {
    fn new(
        start: GlyphPoint,
        segments: Vec<GlyphSegment>,
        stroke_width: f64,
        flat_cap_when_complete: bool,
    ) -> Self {
        let length = segments.iter().map(GlyphSegment::length).sum();
        Self {
            start,
            segments,
            stroke_width,
            flat_cap_when_complete,
            length,
        }
    }

    /// Returns the sequence of segments traced when `drawn_length` viewport units have been drawn.
    pub fn trim_to_length(&self, drawn_length: f64) -> Vec<GlyphSegment> {
        if drawn_length <= 0.0 {
            return Vec::new();
        }
        if drawn_length >= self.length {
            return self.segments.clone();
        }

        let mut out = Vec::with_capacity(self.segments.len());
        let mut remaining = drawn_length;
        for segment in &self.segments {
            let seg_len = segment.length();
            if remaining >= seg_len {
                out.push(segment.clone());
                remaining -= seg_len;
                if remaining <= 1e-6 {
                    break;
                }
            } else {
                out.push(segment.trim_to_length(remaining));
                break;
            }
        }
        out
    }
}

/// Precomputed immutable geometry for the CrossPaste clipboard glyph.
#[derive(Debug)]
pub struct CrossPasteGlyphGeometry {
    pub strokes: Vec<GlyphStrokeSpec>,
    pub shoulder_start: GlyphPoint,
    pub shoulder_segments: Vec<GlyphSegment>,
    pub shoulder_at: f64,
    pub total_length: f64,
}

impl CrossPasteGlyphGeometry {
    /// Returns the shared precomputed glyph geometry.
    pub fn shared() -> &'static Self {
        static GEOMETRY: OnceLock<CrossPasteGlyphGeometry> = OnceLock::new();
        GEOMETRY.get_or_init(Self::build)
    }

    fn build() -> Self {
        let left_side = build_left_side();
        let right_side = build_right_side();
        let clip = build_clip();
        let line1 = build_text_line(102.0, 414.0, 290.0);
        let line2 = build_text_line(102.0, 414.0, 405.0);
        let line3 = build_text_line(101.0, 272.0, 520.0);

        let shoulder_at = left_side.length + right_side.length - SHOULDER_FADE_LENGTH;
        let strokes = vec![left_side, right_side, clip, line1, line2, line3];
        let total_length = strokes.iter().map(|s| s.length).sum();
        let (shoulder_start, shoulder_segments) = build_shoulder();

        Self {
            strokes,
            shoulder_start,
            shoulder_segments,
            shoulder_at,
            total_length,
        }
    }

    /// Computes the shoulder fill opacity in `[0.0, 1.0]` for the given traced `progress`.
    pub fn compute_shoulder_alpha(&self, progress: f64) -> f64 {
        let pen_at = progress.clamp(0.0, 1.0) * self.total_length;
        ((pen_at - self.shoulder_at) / SHOULDER_FADE_LENGTH).clamp(0.0, 1.0)
    }
}

/// Evaluates the Material standard `FastOutSlowIn` curve `cubic-bezier(0.4, 0.0, 0.2, 1.0)`
/// at normalized elapsed time `fraction` in `[0.0, 1.0]`.
pub fn evaluate_easing(fraction: f64) -> f64 {
    if fraction <= 0.0 {
        return 0.0;
    }
    if fraction >= 1.0 {
        return 1.0;
    }

    const X1: f64 = 0.4;
    const Y1: f64 = 0.0;
    const X2: f64 = 0.2;
    const Y2: f64 = 1.0;

    let mut lo = 0.0;
    let mut hi = 1.0;
    let mut t = fraction;
    for _ in 0..8 {
        let x = sample_bezier_1d(X1, X2, t);
        let err = x - fraction;
        if err.abs() < 1e-9 {
            break;
        }
        if err < 0.0 {
            lo = t;
        } else {
            hi = t;
        }
        let dx = sample_bezier_derivative_1d(X1, X2, t);
        if dx.abs() > 1e-6 {
            let next = t - err / dx;
            t = if next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
        } else {
            t = 0.5 * (lo + hi);
        }
    }

    sample_bezier_1d(Y1, Y2, t).clamp(0.0, 1.0)
}

/// Tracks repeated logo clicks within a 5-second window to toggle debug mode on the 5th click,
/// matching Kotlin `CrossPasteLogoView.desktop.kt`, macOS `AnimatedCrossPasteLogoView`, and Windows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DebugTapTracker {
    tap_count: u8,
    first_tap_ms: Option<u64>,
}

impl DebugTapTracker {
    pub const fn new() -> Self {
        Self {
            tap_count: 0,
            first_tap_ms: None,
        }
    }

    /// Records a click at monotonic timestamp `now_ms`. Returns `true` when the 5th click occurs
    /// within [`DEBUG_TAP_WINDOW_MS`] of the first click in the current burst, resetting the state.
    pub fn record_tap(&mut self, now_ms: u64) -> bool {
        match self.first_tap_ms {
            Some(first) if now_ms.saturating_sub(first) <= DEBUG_TAP_WINDOW_MS => {
                self.tap_count = self.tap_count.saturating_add(1);
            }
            _ => {
                self.first_tap_ms = Some(now_ms);
                self.tap_count = 1;
            }
        }

        if self.tap_count >= DEBUG_TAP_REQUIRED_COUNT {
            self.tap_count = 0;
            self.first_tap_ms = None;
            true
        } else {
            false
        }
    }
}

fn sample_bezier_1d(p1: f64, p2: f64, t: f64) -> f64 {
    let mt = 1.0 - t;
    3.0 * mt * mt * t * p1 + 3.0 * mt * t * t * p2 + t * t * t
}

fn sample_bezier_derivative_1d(p1: f64, p2: f64, t: f64) -> f64 {
    let mt = 1.0 - t;
    3.0 * mt * mt * p1 + 6.0 * mt * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
}

fn evaluate_cubic(
    p0: GlyphPoint,
    p1: GlyphPoint,
    p2: GlyphPoint,
    p3: GlyphPoint,
    t: f64,
) -> GlyphPoint {
    let mt = 1.0 - t;
    let mt2 = mt * mt;
    let t2 = t * t;
    let x = mt2 * mt * p0.x + 3.0 * mt2 * t * p1.x + 3.0 * mt * t2 * p2.x + t2 * t * p3.x;
    let y = mt2 * mt * p0.y + 3.0 * mt2 * t * p1.y + 3.0 * mt * t2 * p2.y + t2 * t * p3.y;
    GlyphPoint::new(x, y)
}

fn parameter_for_arc_length(table: &[f64; ARC_LENGTH_SAMPLES + 1], target_length: f64) -> f64 {
    let mut lo = 0_usize;
    let mut hi = ARC_LENGTH_SAMPLES;
    while lo + 1 < hi {
        let mid = (lo + hi) >> 1;
        if table[mid] < target_length {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let seg_start = table[lo];
    let seg_end = table[hi];
    let span = seg_end - seg_start;
    let frac = if span > 1e-9 {
        (target_length - seg_start) / span
    } else {
        0.0
    };
    (lo as f64 + frac) / ARC_LENGTH_SAMPLES as f64
}

const fn pt(x: f64, y: f64) -> GlyphPoint {
    GlyphPoint::new(x, y)
}

fn build_left_side() -> GlyphStrokeSpec {
    let p0 = pt(70.158, 96.99);
    let p1 = pt(0.0, 167.12);
    let p2 = pt(0.0, 568.87);
    let p3 = pt(70.158, 639.0);
    let p4 = pt(445.0, 639.0);

    GlyphStrokeSpec::new(
        p0,
        vec![
            GlyphSegment::cubic(p0, pt(31.41, 96.99), pt(0.0, 128.389), p1),
            GlyphSegment::line(p1, p2),
            GlyphSegment::cubic(p2, pt(0.0, 607.602), pt(31.41, 639.0), p3),
            GlyphSegment::line(p3, p4),
        ],
        OUTLINE_WIDTH,
        false,
    )
}

fn build_right_side() -> GlyphStrokeSpec {
    let p0 = pt(444.948, 639.0);
    let p1 = pt(515.0, 568.87);
    let p2 = pt(515.0, 167.13);
    let p3 = pt(444.948, 97.0);
    let p4 = pt(356.0, 97.0);

    GlyphStrokeSpec::new(
        p0,
        vec![
            GlyphSegment::cubic(p0, pt(483.636, 639.0), pt(515.0, 607.602), p1),
            GlyphSegment::line(p1, p2),
            GlyphSegment::cubic(p2, pt(515.0, 128.398), pt(483.636, 97.0), p3),
            GlyphSegment::line(p3, p4),
        ],
        OUTLINE_WIDTH,
        true,
    )
}

fn build_clip() -> GlyphStrokeSpec {
    let p0 = pt(341.462, 83.414);
    let p1 = pt(257.734, 0.0);
    let p2 = pt(174.006, 83.415);
    let p3 = pt(174.006, 150.845);
    let p4 = pt(201.08, 177.817);
    let p5 = pt(355.62, 177.817);

    GlyphStrokeSpec::new(
        p0,
        vec![
            GlyphSegment::cubic(p0, pt(341.462, 37.345), pt(303.976, 0.0), p1),
            GlyphSegment::cubic(p1, pt(211.493, 0.0), pt(174.006, 37.344), p2),
            GlyphSegment::line(p2, p3),
            GlyphSegment::cubic(p3, pt(174.006, 165.741), pt(186.128, 177.817), p4),
            GlyphSegment::line(p4, p5),
        ],
        OUTLINE_WIDTH,
        false,
    )
}

fn build_text_line(x1: f64, x2: f64, y: f64) -> GlyphStrokeSpec {
    let start = pt(x1, y);
    let end = pt(x2, y);
    GlyphStrokeSpec::new(
        start,
        vec![GlyphSegment::line(start, end)],
        TEXT_LINE_WIDTH,
        false,
    )
}

fn build_shoulder() -> (GlyphPoint, Vec<GlyphSegment>) {
    // SVG: M320 75c18.666.508 32.661.84 41.989.998 9.326.158 14.997.158 17.011 0V118h-30.463c-15.727 0-28.483-12.791-28.511-28.587L320 75Z
    let p0 = pt(320.0, 75.0);
    let p1 = pt(361.989, 75.998);
    let p2 = pt(379.0, 75.998);
    let p3 = pt(379.0, 118.0);
    let p4 = pt(348.537, 118.0);
    let p5 = pt(320.026, 89.413);

    (
        p0,
        vec![
            GlyphSegment::cubic(p0, pt(338.666, 75.508), pt(352.661, 75.84), p1),
            GlyphSegment::cubic(p1, pt(371.315, 76.156), pt(376.986, 76.156), p2),
            GlyphSegment::line(p2, p3),
            GlyphSegment::line(p3, p4),
            GlyphSegment::cubic(p4, pt(332.810, 118.0), pt(320.054, 105.209), p5),
            GlyphSegment::line(p5, p0),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_has_expected_strokes_widths_caps_and_total_length() {
        let geom = CrossPasteGlyphGeometry::shared();
        assert_eq!(geom.strokes.len(), 6);

        assert!((geom.strokes[0].stroke_width - OUTLINE_WIDTH).abs() < 1e-9);
        assert!((geom.strokes[1].stroke_width - OUTLINE_WIDTH).abs() < 1e-9);
        assert!((geom.strokes[2].stroke_width - OUTLINE_WIDTH).abs() < 1e-9);
        assert!((geom.strokes[3].stroke_width - TEXT_LINE_WIDTH).abs() < 1e-9);
        assert!((geom.strokes[4].stroke_width - TEXT_LINE_WIDTH).abs() < 1e-9);
        assert!((geom.strokes[5].stroke_width - TEXT_LINE_WIDTH).abs() < 1e-9);

        assert!(!geom.strokes[0].flat_cap_when_complete);
        assert!(geom.strokes[1].flat_cap_when_complete);
        assert!(!geom.strokes[2].flat_cap_when_complete);
        assert!(!geom.strokes[3].flat_cap_when_complete);
        assert!(!geom.strokes[4].flat_cap_when_complete);
        assert!(!geom.strokes[5].flat_cap_when_complete);

        let sum: f64 = geom.strokes.iter().map(|s| s.length).sum();
        assert!((geom.total_length - sum).abs() < 1e-9);
        assert!(geom.total_length > 2500.0);

        // Text line lengths match Kotlin/macOS/Windows coordinates exactly.
        assert!((geom.strokes[3].length - 312.0).abs() < 1e-6);
        assert!((geom.strokes[4].length - 312.0).abs() < 1e-6);
        assert!((geom.strokes[5].length - 171.0).abs() < 1e-6);
    }

    #[test]
    fn shoulder_alpha_fades_in_linearly_at_end_of_right_side() {
        let geom = CrossPasteGlyphGeometry::shared();
        let before = (geom.shoulder_at - 1.0) / geom.total_length;
        let mid = (geom.shoulder_at + SHOULDER_FADE_LENGTH * 0.5) / geom.total_length;
        let after = (geom.shoulder_at + SHOULDER_FADE_LENGTH + 1.0) / geom.total_length;

        assert_eq!(geom.compute_shoulder_alpha(0.0), 0.0);
        assert_eq!(geom.compute_shoulder_alpha(before), 0.0);
        assert!((geom.compute_shoulder_alpha(mid) - 0.5).abs() < 1e-6);
        assert_eq!(geom.compute_shoulder_alpha(after), 1.0);
        assert_eq!(geom.compute_shoulder_alpha(1.0), 1.0);
    }

    #[test]
    fn easing_is_monotonic_and_fast_out_slow_in() {
        assert_eq!(evaluate_easing(-0.2), 0.0);
        assert_eq!(evaluate_easing(0.0), 0.0);
        assert_eq!(evaluate_easing(1.0), 1.0);
        assert_eq!(evaluate_easing(1.5), 1.0);

        let mut prev = 0.0;
        for i in 1..=100 {
            let t = i as f64 / 100.0;
            let v = evaluate_easing(t);
            assert!(v >= prev, "easing must be monotonic at t={t}: {v} < {prev}");
            prev = v;
        }
        // Standard Material FastOutSlowIn passes above 0.5 at t = 0.5 (~0.80).
        let mid = evaluate_easing(0.5);
        assert!(mid > 0.75 && mid < 0.85, "unexpected midpoint easing {mid}");
    }

    #[test]
    fn stroke_trimming_preserves_continuity_and_endpoints() {
        let geom = CrossPasteGlyphGeometry::shared();
        for stroke in &geom.strokes {
            assert!(stroke.trim_to_length(0.0).is_empty());

            let full = stroke.trim_to_length(stroke.length);
            assert_eq!(full.len(), stroke.segments.len());

            let half = stroke.trim_to_length(stroke.length * 0.5);
            assert!(!half.is_empty());
            assert!((half[0].start().distance_to(stroke.start)) < 1e-6);
            for pair in half.windows(2) {
                assert!(pair[0].end().distance_to(pair[1].start()) < 1e-6);
            }
        }
    }

    #[test]
    fn debug_tap_tracker_triggers_on_fifth_tap_within_five_seconds() {
        let mut tracker = DebugTapTracker::new();
        assert!(!tracker.record_tap(1_000));
        assert!(!tracker.record_tap(2_000));
        assert!(!tracker.record_tap(3_000));
        assert!(!tracker.record_tap(4_000));
        assert!(tracker.record_tap(6_000)); // 6000 - 1000 == 5000 ms (inclusive)

        // State resets after triggering
        assert!(!tracker.record_tap(6_100));
        assert!(!tracker.record_tap(6_200));

        // Window expiry resets burst to 1
        assert!(!tracker.record_tap(12_000));
        assert!(!tracker.record_tap(12_500));
        assert!(!tracker.record_tap(13_000));
        assert!(!tracker.record_tap(13_500));
        assert!(tracker.record_tap(14_000));
    }
}
