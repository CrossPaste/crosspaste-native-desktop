//! String semantics that must match Kotlin/JVM exactly.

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
