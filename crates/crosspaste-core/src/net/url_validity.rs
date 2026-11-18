//! Whether a text paste also gets a URL item next to it (`GenerateUrlPlugin`).
//!
//! The desktop's rule is that `java.net.URI(value).toURL()` does not throw; this uses the `url`
//! crate, which implements the WHATWG URL standard, behind two checks the desktop relies on: a
//! protocol whitelist (only the handlers CrossPaste ships) and a rejection of whitespace and
//! control characters (the `url` crate would percent-encode them, and the desktop treats them as
//! invalid). The two rules still differ on malformed and exotic input — see "Known, intentional
//! divergences" in `docs/REWRITE.md`. `kotlin_pasteboard_golden.json` `urls` keeps Kotlin's
//! answers, and `kotlin_pasteboard_golden.rs` pins both sides.

use url::Url;

/// The protocols the desktop has a handler for. A text with any other scheme is not a URL item,
/// so `javascript:`, `data:`, `tel:`, and application schemes cannot slip in.
const HANDLED_PROTOCOLS: [&str; 8] = [
    "ftp", "http", "https", "jmod", "jrt", "file", "jar", "mailto",
];

/// `DesktopUrlUtils.isValidUrl`, close enough for the URL-item heuristic.
pub fn is_valid_url(value: &str) -> bool {
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    match Url::parse(value) {
        Ok(url) => HANDLED_PROTOCOLS.contains(&url.scheme()),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_valid_url;

    /// The two checks the `url` crate does not make: only the shipped protocols are URLs, and
    /// whitespace or control characters anywhere make the text invalid.
    #[test]
    fn rejects_unhandled_protocols_and_whitespace() {
        assert!(!is_valid_url("javascript:alert(1)"));
        assert!(!is_valid_url("data:text/plain,hi"));
        assert!(!is_valid_url("tel:+123456"));
        assert!(!is_valid_url("urn:isbn:0451450523"));
        assert!(!is_valid_url("custom-scheme://x"));
        assert!(!is_valid_url("https://example.com/a b"));
        assert!(!is_valid_url("  https://example.com  "));
        assert!(!is_valid_url("https://example.com/a\u{0}b"));
        assert!(is_valid_url("https://example.com/a%20b"));
        assert!(is_valid_url("file:///tmp/a.txt"));
        assert!(is_valid_url("mailto:someone@example.com"));
    }
}
