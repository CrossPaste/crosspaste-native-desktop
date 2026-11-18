//! The last segment of a URI reference's path, as Kotlin `DesktopImageTypePlugin` names an image
//! copied from a web page: `java.net.URI(src).path` with the trailing slash removed, after the
//! last `/`. Implemented from RFC 2396, which `java.net.URI` follows: a reference that is not
//! RFC 2396 syntax (a space, an excluded character, a bad escape) has no name, an opaque URI
//! (`data:`, `mailto:`) has no path, and escapes in the path are decoded as UTF-8.

/// RFC 2396 section 2.4.3 `delims` and `unwise`, minus `%` and `#` (checked separately).
const EXCLUDED: [char; 9] = ['<', '>', '"', '{', '}', '|', '\\', '^', '`'];

/// Characters `java.net.URI` rejects anywhere: controls, spaces (including the Unicode space
/// separators), and the excluded ones; `%` must start a two-hex-digit escape, and there is at
/// most one `#`.
fn is_valid(value: &str) -> bool {
    let mut chars = value.chars();
    let mut fragment = false;
    while let Some(c) = chars.next() {
        if c.is_control() || c.is_whitespace() || EXCLUDED.contains(&c) {
            return false;
        }
        match c {
            '%' => {
                let escape = (chars.next(), chars.next());
                if !matches!(escape, (Some(h), Some(l)) if h.is_ascii_hexdigit() && l.is_ascii_hexdigit())
                {
                    return false;
                }
            }
            '#' if fragment => return false,
            '#' => fragment = true,
            _ => {}
        }
    }
    true
}

/// The scheme's length, when `value` starts with `alpha *( alpha | digit | "+" | "-" | "." ) ":"`.
fn scheme_len(value: &str) -> Option<usize> {
    let colon = value.find(':')?;
    let scheme = &value[..colon];
    let mut chars = scheme.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
    .then_some(colon)
}

fn percent_decode(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = path
                .get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `java.net.URI(value).getPath()`, or `None` for an invalid or opaque URI.
pub fn uri_path(value: &str) -> Option<String> {
    if !is_valid(value) {
        return None;
    }
    let mut rest = value;
    if let Some(len) = scheme_len(value) {
        rest = &value[len + 1..];
        if !rest.starts_with('/') {
            return None;
        }
    }
    let rest = rest.split('#').next().unwrap_or_default();
    let rest = rest.split('?').next().unwrap_or_default();
    let path = match rest.strip_prefix("//") {
        Some(authority_and_path) => authority_and_path
            .find('/')
            .map_or("", |slash| &authority_and_path[slash..]),
        None => rest,
    };
    Some(percent_decode(path))
}

/// Kotlin `getLastPathSegment`.
pub fn last_path_segment(value: &str) -> Option<String> {
    let path = uri_path(value)?;
    let path = path.strip_suffix('/').unwrap_or(&path);
    if path.is_empty() || path == "/" {
        return None;
    }
    Some(path.rsplit('/').next().unwrap_or(path).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_segments() {
        for (src, expected) in [
            ("https://example.com/a/photo.jpg?x=1", Some("photo.jpg")),
            ("https://example.com/pictures/cat", Some("cat")),
            ("https://example.com/j/k/", Some("k")),
            ("https://example.com/l/a%3Ab%7Cc.png", Some("a:b|c.png")),
            ("https://example.com/%E4%BD%A0.png", Some("你.png")),
            ("m/n.png", Some("n.png")),
            ("n.png#frag", Some("n.png")),
            ("/root.png", Some("root.png")),
            ("data:image/png;base64,AAAA", None),
            ("https://exa mple.com/o p.png", None),
            ("https://example.com", None),
            ("https://example.com/", None),
            ("", None),
            ("https://example.com/a%zz.png", None),
            ("https://example.com/a|b.png", None),
        ] {
            assert_eq!(last_path_segment(src).as_deref(), expected, "{src}");
        }
    }
}
