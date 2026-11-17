//! Port of Kotlin `ColorParser` and `CssColor` (app `utils`), which turn CSS color text into the
//! ARGB integers a color paste item stores (`toArgb()` of the Compose `Color` Kotlin builds).
//!
//! Checked against `kotlin_pasteboard_golden.json` `colors`. Kotlin's regular expressions are
//! parsed by hand here: their `\s` is ASCII whitespace only, and none of them backtracks into a
//! second reading of a component, so a straight scan gives the same groups.

use crate::text::{java_decimal_digit, kotlin_trim};

include!("css_colors.rs");

/// Kotlin `ColorParser.toColor`: hex (with or without `#`), `rgb()`, `rgba()`, `hsl()`,
/// `hsla()`, a CSS color name, or `transparent`, as an ARGB integer.
pub fn to_color(value: &str) -> Option<i32> {
    if let Some(color) = parse_hex_color(value) {
        return Some(color);
    }
    let real = kotlin_trim(value);
    let rgb = [Part::Value, Part::Value, Part::Value];
    if real.starts_with("rgb")
        && let Some(parts) = match_function(real, "rgb", &rgb)
    {
        return Some(rgb_color(&parts, None));
    }
    let rgba = [Part::Value, Part::Value, Part::Value, Part::Opacity];
    if real.starts_with("rgba")
        && let Some(parts) = match_function(real, "rgba", &rgba)
    {
        return Some(rgb_color(&parts[..3], Some(parse_opacity(parts[3]))));
    }
    let hsl = [Part::Value, Part::Percentage, Part::Percentage];
    if real.starts_with("hsl")
        && let Some(parts) = match_function(real, "hsl", &hsl)
    {
        return Some(hsl_color(&parts, None));
    }
    let hsla = [
        Part::Value,
        Part::Percentage,
        Part::Percentage,
        Part::Opacity,
    ];
    if real.starts_with("hsla")
        && let Some(parts) = match_function(real, "hsla", &hsla)
    {
        return Some(hsl_color(&parts[..3], Some(parse_opacity(parts[3]))));
    }
    let name = kotlin_trim(value).to_lowercase();
    if let Some(&(_, r, g, b)) = CSS_COLORS.iter().find(|(css, ..)| *css == name) {
        // `CssColor.toColor()`: the float constructor with the components over 255.
        return Some(float_color(
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            1.0,
        ));
    }
    if value == "transparent" {
        return Some(float_color(0.0, 0.0, 0.0, 0.0));
    }
    None
}

/// Kotlin `ColorParser.parseHexColor`: 3, 4, 6, or 8 hex digits after an optional `#`.
/// Kotlin counts UTF-16 units and reads each pair with `toIntOrNull(16)`, which takes a sign
/// and any Unicode decimal digit, as here.
pub fn parse_hex_color(hex: &str) -> Option<i32> {
    let clean = hex.strip_prefix('#').unwrap_or(hex);
    let units: Vec<u16> = clean.encode_utf16().collect();
    let pair = |range: std::ops::Range<usize>| kotlin_hex_to_int(&units[range]);
    let doubled = |index: usize| kotlin_hex_to_int(&[units[index], units[index]]);
    match units.len() {
        3 => Some(int_color(doubled(0)?, doubled(1)?, doubled(2)?, 0xFF)),
        4 => Some(int_color(
            doubled(0)?,
            doubled(1)?,
            doubled(2)?,
            doubled(3)?,
        )),
        6 => Some(int_color(pair(0..2)?, pair(2..4)?, pair(4..6)?, 0xFF)),
        8 => Some(int_color(
            pair(0..2)?,
            pair(2..4)?,
            pair(4..6)?,
            pair(6..8)?,
        )),
        _ => None,
    }
}

/// Compose `Color(red: Int, green: Int, blue: Int, alpha: Int)`: each component masked to a
/// byte.
fn int_color(r: i32, g: i32, b: i32, a: i32) -> i32 {
    ((a & 0xFF) << 24) | ((r & 0xFF) << 16) | ((g & 0xFF) << 8) | (b & 0xFF)
}

/// Compose `Color(red: Float, green: Float, blue: Float, alpha: Float)` in sRGB, then
/// `toArgb()`: `(x * 255 + 0.5).toInt()` per component, in `Float`.
fn float_color(r: f32, g: f32, b: f32, a: f32) -> i32 {
    let byte = |x: f32| {
        // `fastCoerceIn(0, 1)` lets NaN through, as `clamp` does; `toInt()` maps it to 0, as
        // `as` does.
        let x = x.clamp(0.0, 1.0);
        (x * 255.0 + 0.5) as i32
    };
    (byte(a) << 24) | (byte(r) << 16) | (byte(g) << 8) | byte(b)
}

/// Kotlin `Float.roundToInt()` (Java `Math.round`): `floor(x + 0.5)`, saturating.
fn round_to_int(x: f32) -> i32 {
    if x.is_nan() {
        return 0;
    }
    (f64::from(x) + 0.5).floor() as i32
}

/// Kotlin `String.toFloatOrNull()` for the number shapes the patterns let through.
fn to_float(text: &str) -> Option<f32> {
    text.parse().ok()
}

/// Kotlin `String.toIntOrNull(16)` on UTF-16 units: an optional sign, then digits as Java's
/// `Character.digit` reads them (ASCII and fullwidth `A`-`F`, and Unicode decimal digits).
fn kotlin_hex_to_int(units: &[u16]) -> Option<i32> {
    let (negative, digits) = match units.first()? {
        0x2D => (true, &units[1..]),
        0x2B => (false, &units[1..]),
        _ => (false, units),
    };
    if digits.is_empty() {
        return None;
    }
    let mut value: i32 = 0;
    for &unit in digits {
        value = value * 16 + java_hex_digit(unit)?;
    }
    Some(if negative { -value } else { value })
}

fn java_hex_digit(unit: u16) -> Option<i32> {
    let c = char::from_u32(u32::from(unit))?;
    match c {
        '0'..='9' => Some(c as i32 - '0' as i32),
        'a'..='f' => Some(c as i32 - 'a' as i32 + 10),
        'A'..='F' => Some(c as i32 - 'A' as i32 + 10),
        '\u{FF21}'..='\u{FF26}' => Some(c as i32 - 0xFF21 + 10),
        '\u{FF41}'..='\u{FF46}' => Some(c as i32 - 0xFF41 + 10),
        _ => java_decimal_digit(c).map(|d| d as i32),
    }
}

#[derive(Clone, Copy)]
enum Part {
    /// `((?:\+|\-)?(?:[0-9]*\.[0-9]*|[0-9]+)%?)`
    Value,
    /// `((?:\+|\-)?(?:(?:[0-9]*\.[0-9]*|[0-9]+)%|0))`
    Percentage,
    /// `([0-9]*\.[0-9]*|[0-9]+)`
    Opacity,
}

/// Java `\s`: ASCII whitespace only.
fn is_java_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0B | 0x0C | b'\r')
}

/// `^name\s*\(\s*P\s*,\s*P ... \s*\)$`, returning each part's text.
fn match_function<'a>(text: &'a str, name: &str, parts: &[Part]) -> Option<Vec<&'a str>> {
    let bytes = text.as_bytes();
    let mut pos = name.len();
    if !text.starts_with(name) {
        return None;
    }
    let skip_space = |pos: &mut usize| {
        while *pos < bytes.len() && is_java_space(bytes[*pos]) {
            *pos += 1;
        }
    };
    let expect = |pos: &mut usize, b: u8| {
        if bytes.get(*pos) == Some(&b) {
            *pos += 1;
            true
        } else {
            false
        }
    };
    skip_space(&mut pos);
    if !expect(&mut pos, b'(') {
        return None;
    }
    let mut found = Vec::with_capacity(parts.len());
    for (index, part) in parts.iter().enumerate() {
        skip_space(&mut pos);
        let start = pos;
        pos = scan_part(bytes, pos, *part)?;
        found.push(&text[start..pos]);
        skip_space(&mut pos);
        let separator = if index + 1 == parts.len() { b')' } else { b',' };
        if !expect(&mut pos, separator) {
            return None;
        }
    }
    (pos == bytes.len()).then_some(found)
}

/// `[0-9]*\.[0-9]*|[0-9]+` from `pos`, returning where it ends.
fn scan_number(bytes: &[u8], mut pos: usize) -> Option<usize> {
    let digits_start = pos;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        return Some(pos);
    }
    (pos > digits_start).then_some(pos)
}

fn scan_part(bytes: &[u8], mut pos: usize, part: Part) -> Option<usize> {
    if !matches!(part, Part::Opacity) && matches!(bytes.get(pos), Some(b'+' | b'-')) {
        pos += 1;
    }
    match part {
        Part::Opacity => scan_number(bytes, pos),
        Part::Value => {
            let end = scan_number(bytes, pos)?;
            Some(if bytes.get(end) == Some(&b'%') {
                end + 1
            } else {
                end
            })
        }
        Part::Percentage => {
            if let Some(end) = scan_number(bytes, pos)
                && bytes.get(end) == Some(&b'%')
            {
                return Some(end + 1);
            }
            (bytes.get(pos) == Some(&b'0')).then_some(pos + 1)
        }
    }
}

/// `parseRgbComponent`.
fn rgb_component(part: &str) -> i32 {
    let s = kotlin_trim(part);
    let value = match s.strip_suffix('%') {
        Some(pct) => round_to_int(to_float(pct).unwrap_or(0.0) / 100.0 * 255.0),
        None => to_float(s).map_or(0, round_to_int),
    };
    value.clamp(0, 255)
}

/// `parseOpacity`: a missing value is opaque; the result is clamped to `0..1`.
fn parse_opacity(part: &str) -> f32 {
    to_float(kotlin_trim(part)).unwrap_or(1.0).clamp(0.0, 1.0)
}

fn rgb_color(parts: &[&str], alpha: Option<f32>) -> i32 {
    let [r, g, b] = [0, 1, 2].map(|i| rgb_component(parts[i]));
    float_color(
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        alpha.unwrap_or(1.0),
    )
}

/// `parseHue`: degrees, or a percentage of the circle, wrapped into `0..360`.
fn parse_hue(part: &str) -> f32 {
    let s = kotlin_trim(part);
    let raw = match s.strip_suffix('%') {
        Some(pct) => to_float(pct).unwrap_or(0.0) / 100.0 * 360.0,
        None => to_float(s).unwrap_or(0.0),
    };
    // Kotlin adds 360 until non-negative, which never ends for -Infinity; stop at 0 instead.
    if !raw.is_finite() {
        return 0.0;
    }
    let mut value = raw;
    while value < 0.0 {
        value += 360.0;
    }
    value % 360.0
}

/// `parsePct01`.
fn parse_pct01(part: &str) -> f32 {
    let s = kotlin_trim(part);
    let pct = to_float(s.strip_suffix('%').unwrap_or(s)).unwrap_or(0.0);
    pct.clamp(0.0, 100.0) / 100.0
}

fn hsl_color(parts: &[&str], alpha: Option<f32>) -> i32 {
    let h = parse_hue(parts[0]);
    let s = parse_pct01(parts[1]);
    let l = parse_pct01(parts[2]);
    let opaque = hsl_to_color(h / 360.0, s, l);
    match alpha {
        None => opaque,
        // `color.copy(alpha = a)`: the components read back as floats, then the float
        // constructor.
        Some(a) => {
            let channel = |shift: i32| ((opaque >> shift) & 0xFF) as f32 / 255.0;
            float_color(channel(16), channel(8), channel(0), a)
        }
    }
}

/// `hslToColor`, in `Float`, built with the integer constructor.
fn hsl_to_color(h: f32, s: f32, l: f32) -> i32 {
    if s == 0.0 {
        let v = round_to_int(l * 255.0);
        return int_color(v, v, v, 0xFF);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue2rgb = |t0: f32| {
        let mut t = t0;
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 1.0 / 2.0 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let r = round_to_int(hue2rgb(h + 1.0 / 3.0) * 255.0);
    let g = round_to_int(hue2rgb(h) * 255.0);
    let b = round_to_int(hue2rgb(h - 1.0 / 3.0) * 255.0);
    int_color(r, g, b, 0xFF)
}
