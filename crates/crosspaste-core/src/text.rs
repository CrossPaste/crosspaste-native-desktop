//! String semantics that must match Kotlin/JVM exactly.

use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use std::cmp::Ordering;

/// Kotlin `String` ordering: lexicographic by UTF-16 code unit (differs from Rust's
/// code-point order for supplementary characters vs. U+E000..U+FFFF).
pub fn cmp_utf16(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// Kotlin `Char.isWhitespace()` (`Character.isWhitespace || Character.isSpaceChar`): Unicode
/// White_Space plus the ASCII separators U+001C..U+001F, minus U+0085 (NEL), which the JDK
/// does not treat as whitespace.
pub fn is_kotlin_whitespace(c: char) -> bool {
    c != '\u{85}' && (c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

/// Kotlin `String.trim()`.
pub fn kotlin_trim(text: &str) -> &str {
    text.trim_matches(is_kotlin_whitespace)
}

/// Kotlin `String.take(max)`: the longest prefix of `s` that is at most `max` UTF-16 code units,
/// except that it never splits a character (Kotlin may split a surrogate pair).
pub fn take_utf16(s: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, c) in s.char_indices() {
        units += c.len_utf16();
        if units > max {
            return &s[..index];
        }
    }
    s
}

/// Java `Character.digit(c, 10)` for a Unicode decimal digit (general category Nd). Unicode
/// lays every decimal digit set out as ten consecutive code points from zero.
pub fn java_decimal_digit(c: char) -> Option<u32> {
    if c.is_ascii_digit() {
        return Some(c as u32 - '0' as u32);
    }
    let is_digit = |cp: u32| {
        char::from_u32(cp).is_some_and(|c| general_category(c) == GeneralCategory::DecimalNumber)
    };
    let cp = c as u32;
    if !is_digit(cp) {
        return None;
    }
    let mut start = cp;
    while start > 0 && is_digit(start - 1) {
        start -= 1;
    }
    Some((cp - start) % 10)
}

/// Java `Character.isLetter` (general category L*).
pub fn java_is_letter(c: char) -> bool {
    GeneralCategoryGroup::Letter.contains(general_category(c))
}

/// Java `Character.isLetterOrDigit`.
pub fn java_is_letter_or_digit(c: char) -> bool {
    java_is_letter(c) || general_category(c) == GeneralCategory::DecimalNumber
}

/// Java `Character.isSpaceChar` (Zs, Zl, Zp).
pub fn java_is_space_char(c: char) -> bool {
    GeneralCategoryGroup::Separator.contains(general_category(c))
}

/// Java `Character.isWhitespace`: separators other than the no-break spaces, and the ASCII
/// controls `\t`..`\r` and `\u001C`..`\u001F`.
pub fn java_is_whitespace(c: char) -> bool {
    matches!(c, '\t'..='\r' | '\u{1C}'..='\u{1F}')
        || (java_is_space_char(c) && !matches!(c, '\u{A0}' | '\u{2007}' | '\u{202F}'))
}

fn general_category(c: char) -> GeneralCategory {
    CodePointMapData::<GeneralCategory>::new().get(c)
}

/// Java `String(bytes, UTF_8)` (`String.decodeUTF8_UTF16`, JDK 25): UTF-8 with each malformed
/// sequence replaced by U+FFFD. Java groups the bytes of a malformed sequence differently from
/// [`String::from_utf8_lossy`]: an encoded surrogate (`ED A0 80`) is one replacement, not three,
/// and a truncated four-byte sequence followed by a byte that cannot continue it is one.
pub fn java_utf8_lossy(src: &[u8]) -> String {
    const REPL: char = '\u{FFFD}';
    let not_continuation = |b: u8| b & 0xc0 != 0x80;
    let malformed3 = |b1: u8, b2: u8, b3: u8| {
        (b1 == 0xe0 && b2 & 0xe0 == 0x80) || not_continuation(b2) || not_continuation(b3)
    };
    let malformed3_2 = |b1: u8, b2: u8| (b1 == 0xe0 && b2 & 0xe0 == 0x80) || not_continuation(b2);
    let malformed4_2 = |b1: u8, b2: u8| {
        (b1 == 0xf0 && !(0x90..=0xbf).contains(&b2))
            || (b1 == 0xf4 && b2 & 0xf0 != 0x80)
            || not_continuation(b2)
    };

    let mut out = String::with_capacity(src.len());
    let len = src.len();
    let mut sp = 0;
    while sp < len {
        let b1 = src[sp];
        sp += 1;
        if b1 < 0x80 {
            out.push(char::from(b1));
        } else if b1 >> 5 == 0b110 && b1 & 0x1e != 0 {
            if sp < len {
                let b2 = src[sp];
                sp += 1;
                if not_continuation(b2) {
                    out.push(REPL);
                    sp -= 1;
                } else {
                    let c = (u32::from(b1 & 0x1f) << 6) | u32::from(b2 & 0x3f);
                    out.push(char::from_u32(c).unwrap_or(REPL));
                }
                continue;
            }
            out.push(REPL);
            break;
        } else if b1 >> 4 == 0b1110 {
            if sp + 1 < len {
                let (b2, b3) = (src[sp], src[sp + 1]);
                sp += 2;
                if malformed3(b1, b2, b3) {
                    out.push(REPL);
                    // Java's `malformed3`: skip only the bytes that could not start anew.
                    sp -= 2;
                    if !((b1 == 0xe0 && b2 & 0xe0 == 0x80) || not_continuation(b2)) {
                        sp += 1;
                    }
                } else {
                    let c = (u32::from(b1 & 0x0f) << 12)
                        | (u32::from(b2 & 0x3f) << 6)
                        | u32::from(b3 & 0x3f);
                    // A surrogate is one malformed sequence of three bytes.
                    out.push(char::from_u32(c).unwrap_or(REPL));
                }
                continue;
            }
            if sp < len && malformed3_2(b1, src[sp]) {
                out.push(REPL);
                continue;
            }
            out.push(REPL);
            break;
        } else if b1 >> 3 == 0b11110 {
            if sp + 2 < len {
                let (b2, b3, b4) = (src[sp], src[sp + 1], src[sp + 2]);
                sp += 3;
                let uc = (u32::from(b1 & 0x07) << 18)
                    | (u32::from(b2 & 0x3f) << 12)
                    | (u32::from(b3 & 0x3f) << 6)
                    | u32::from(b4 & 0x3f);
                let malformed = not_continuation(b2)
                    || not_continuation(b3)
                    || not_continuation(b4)
                    || !(0x10000..=0x10ffff).contains(&uc);
                if malformed {
                    out.push(REPL);
                    // Java's `malformed4`.
                    sp -= 3;
                    if !(b1 > 0xf4 || malformed4_2(b1, b2)) {
                        sp += if not_continuation(b3) { 1 } else { 2 };
                    }
                } else {
                    out.push(char::from_u32(uc).unwrap_or(REPL));
                }
                continue;
            }
            if b1 > 0xf4 || (sp < len && malformed4_2(b1, src[sp])) {
                out.push(REPL);
                continue;
            }
            sp += 1;
            out.push(REPL);
            if sp < len && not_continuation(src[sp]) {
                continue;
            }
            break;
        } else {
            out.push(REPL);
        }
    }
    out
}

#[cfg(test)]
mod java_utf8_tests {
    use super::java_utf8_lossy;

    #[test]
    fn matches_the_kotlin_pasteboard_reads() {
        // `text_invalid_utf8` and `text_invalid_sequences` of kotlin_pasteboard_golden.json.
        assert_eq!(
            java_utf8_lossy(&[0x61, 0xFF, 0x62, 0xC3]),
            "a\u{FFFD}b\u{FFFD}"
        );
        let bytes = [
            0x41, 0xE0, 0x80, 0x80, 0x42, 0xF0, 0x9F, 0x98, 0x43, 0xED, 0xA0, 0x80, 0x44, 0xC0,
            0xAF, 0x45, 0xF4, 0x90, 0x80, 0x80, 0x46, 0xE2, 0x82,
        ];
        let r = "\u{FFFD}";
        assert_eq!(
            java_utf8_lossy(&bytes),
            format!("A{r}{r}{r}B{r}C{r}D{r}{r}E{r}{r}{r}{r}F{r}")
        );
    }

    #[test]
    fn valid_utf8_is_unchanged() {
        let text = "a é 中 😀 \u{0}";
        assert_eq!(java_utf8_lossy(text.as_bytes()), text);
    }
}
