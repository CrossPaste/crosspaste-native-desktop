//! String semantics that must match Kotlin/JVM exactly.

use std::cmp::Ordering;

/// Kotlin `String` ordering: lexicographic by UTF-16 code unit (differs from Rust's
/// code-point order for supplementary characters vs. U+E000..U+FFFF).
pub fn cmp_utf16(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// Kotlin `Char.isWhitespace()`: Unicode White_Space plus the ASCII separators U+001C..U+001F
/// that `Character.isWhitespace` also accepts.
pub fn is_kotlin_whitespace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Kotlin `String.trim()`.
pub fn kotlin_trim(text: &str) -> &str {
    text.trim_matches(is_kotlin_whitespace)
}
