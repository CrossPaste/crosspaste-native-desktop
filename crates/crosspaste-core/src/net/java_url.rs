//! The parts of `java.net.URI` and `java.net.URL` (JDK 25) that the Kotlin desktop relies on
//! when it collects a pasteboard:
//!
//! - [`is_valid_url`]: `DesktopUrlUtils.isValidUrl`, `URI(s).toURL()` succeeding. A text paste
//!   that passes gets a URL item next to it (`GenerateUrlPlugin`).
//! - [`url_to_string`]: `URL(s).toString()`. Kotlin stores an `application/x-java-url` paste
//!   verbatim when the transfer data is a `String` and uses this normalization only for a
//!   `java.net.URL` object (`DesktopUrlTypePlugin`).
//!
//! Checked against `kotlin_pasteboard_golden.json` `urls` and `javaUrls`. Both follow the JDK
//! sources line by line, on UTF-16 units as Java strings are indexed. Only the built-in protocol
//! handlers exist (`file`, `ftp`, `http`, `https`, `jar`, `jmod`, `jrt`, `mailto`), and the
//! default `jdk.net.url.delayParsing=false` applies, so hosts, user info, and authorities are
//! checked while parsing.

use crate::text::{
    java_decimal_digit, java_is_letter, java_is_letter_or_digit, java_is_space_char,
    java_is_whitespace,
};

/// `DesktopUrlUtils.isValidUrl`: `URI(string).toURL()` does not throw.
pub fn is_valid_url(string: &str) -> bool {
    let units: Vec<u16> = string.encode_utf16().collect();
    let Ok(uri) = UriParser::new(&units).parse() else {
        return false;
    };
    if !uri.scheme {
        return false;
    }
    // `toURL()` requires an absolute URI, then builds `URL(null, uri.toString())`, and
    // `uri.toString()` is the input. A `url:` URI is special: `URL.of` first re-parses the
    // spec after the prefix as a URI and fails when that does not parse (`URL.java`). The URL
    // constructor strips the prefix itself, so this is the one rule `parse_url` does not carry.
    if region_matches_ignore_case(&units, 0, "url:") && UriParser::new(&units[4..]).parse().is_err()
    {
        return false;
    }
    parse_url(&units).is_ok()
}

/// `URL(spec).toString()`, or `None` where the constructor throws.
pub fn url_to_string(spec: &str) -> Option<String> {
    let units: Vec<u16> = spec.encode_utf16().collect();
    parse_url(&units).ok().map(|url| url.external_form())
}

type Units<'a> = &'a [u16];

fn unit(c: char) -> u16 {
    c as u16
}

fn index_of(s: Units<'_>, c: char, from: usize) -> Option<usize> {
    s.get(from..)?
        .iter()
        .position(|&u| u == unit(c))
        .map(|i| i + from)
}

fn last_index_of(s: Units<'_>, c: char) -> Option<usize> {
    s.iter().rposition(|&u| u == unit(c))
}

/// A BMP character as Java's `char`; a surrogate half is no character at all.
fn as_char(u: u16) -> Option<char> {
    char::from_u32(u32::from(u))
}

/// Java `Integer.parseInt(s, begin, end, 10)`: a sign, then decimal digits as
/// `Character.digit` reads them.
fn parse_int(s: Units<'_>) -> Result<i32, ()> {
    let (negative, digits) = match s.first() {
        Some(&u) if u == unit('-') => (true, &s[1..]),
        Some(&u) if u == unit('+') => (false, &s[1..]),
        Some(_) => (false, s),
        None => return Err(()),
    };
    if digits.is_empty() {
        return Err(());
    }
    let mut value: i64 = 0;
    for &u in digits {
        let digit = as_char(u).and_then(java_decimal_digit).ok_or(())?;
        value = value * 10 + i64::from(digit);
        if value > i64::from(i32::MAX) + 1 {
            return Err(());
        }
    }
    let value = if negative { -value } else { value };
    i32::try_from(value).map_err(|_| ())
}

// ---- java.net.URI ----

/// `URI.match`: a character in a 128-bit ASCII class; NUL and non-ASCII never match.
fn uri_match(c: u16, low: u64, high: u64) -> bool {
    match c {
        0 => false,
        1..=63 => (1u64 << c) & low != 0,
        64..=127 => (1u64 << (c - 64)) & high != 0,
        _ => false,
    }
}

const L_DIGIT: u64 = 0x3FF000000000000;
const H_DIGIT: u64 = 0;
const H_UPALPHA: u64 = 0x7FFFFFE;
const H_LOWALPHA: u64 = 0x7FFFFFE00000000;
const L_ALPHA: u64 = 0;
const H_ALPHA: u64 = H_LOWALPHA | H_UPALPHA;
const L_ALPHANUM: u64 = L_DIGIT | L_ALPHA;
const H_ALPHANUM: u64 = H_DIGIT | H_ALPHA;
const L_HEX: u64 = L_DIGIT;
const H_HEX: u64 = 0x7E0000007E;
const L_MARK: u64 = 0x678200000000;
const H_MARK: u64 = 0x4000000080000000;
const L_UNRESERVED: u64 = L_ALPHANUM | L_MARK;
const H_UNRESERVED: u64 = H_ALPHANUM | H_MARK;
const L_RESERVED: u64 = 0xAC00985000000000;
const H_RESERVED: u64 = 0x28000001;
const L_ESCAPED: u64 = 1;
const H_ESCAPED: u64 = 0;
const L_URIC: u64 = L_RESERVED | L_UNRESERVED | L_ESCAPED;
const H_URIC: u64 = H_RESERVED | H_UNRESERVED | H_ESCAPED;
const L_PCHAR: u64 = L_UNRESERVED | L_ESCAPED | 0x2400185000000000;
const H_PCHAR: u64 = H_UNRESERVED | H_ESCAPED | 0x1;
const L_PATH: u64 = L_PCHAR | 0x800800000000000;
const H_PATH: u64 = H_PCHAR;
const L_DASH: u64 = 0x200000000000;
const H_DASH: u64 = 0;
const L_DOT: u64 = 0x400000000000;
const H_DOT: u64 = 0;
const L_USERINFO: u64 = L_UNRESERVED | L_ESCAPED | 0x2C00185000000000;
const H_USERINFO: u64 = H_UNRESERVED | H_ESCAPED;
const L_REG_NAME: u64 = L_UNRESERVED | L_ESCAPED | 0x2C00185000000000;
const H_REG_NAME: u64 = H_UNRESERVED | H_ESCAPED | 0x1;
const L_SERVER: u64 = L_USERINFO | L_ALPHANUM | L_DASH | 0x400400000000000;
const H_SERVER: u64 = H_USERINFO | H_ALPHANUM | H_DASH | 0x28000001;
const L_SERVER_PERCENT: u64 = L_SERVER | 0x2000000000;
const H_SERVER_PERCENT: u64 = H_SERVER;
const L_SCHEME: u64 = L_ALPHA | L_DIGIT | 0x680000000000;
const H_SCHEME: u64 = H_ALPHA | H_DIGIT;
const L_SCOPE_ID: u64 = L_ALPHANUM | 0x400000000000;
const H_SCOPE_ID: u64 = H_ALPHANUM | 0x80000000;

/// What `URI` keeps of a parse; only whether it has a scheme matters here.
struct ParsedUri {
    scheme: bool,
}

/// `URI.Parser` with `requireServerAuthority = false` (`new URI(String)`). A `URISyntaxException`
/// is `Err(())`.
struct UriParser<'a> {
    input: Units<'a>,
    scheme: bool,
    ipv6_byte_count: usize,
}

type Parse<T> = Result<T, ()>;

impl<'a> UriParser<'a> {
    fn new(input: Units<'a>) -> Self {
        Self {
            input,
            scheme: false,
            ipv6_byte_count: 0,
        }
    }

    fn c(&self, i: usize) -> u16 {
        self.input[i]
    }

    fn at(&self, start: usize, end: usize, c: char) -> bool {
        start < end && self.c(start) == unit(c)
    }

    fn at_str(&self, start: usize, end: usize, s: &str) -> bool {
        let s: Vec<u16> = s.encode_utf16().collect();
        s.len() <= end.saturating_sub(start) && self.input[start..start + s.len()] == s[..]
    }

    fn scan_char(&self, start: usize, end: usize, c: char) -> usize {
        if self.at(start, end, c) {
            start + 1
        } else {
            start
        }
    }

    /// `scan(start, end, err, stop)`: `None` (Java's -1) on an `err` character.
    fn scan_err_stop(&self, start: usize, end: usize, err: &str, stop: &str) -> Option<usize> {
        let mut p = start;
        while p < end {
            let c = self.c(p);
            if err.encode_utf16().any(|e| e == c) {
                return None;
            }
            if stop.encode_utf16().any(|s| s == c) {
                break;
            }
            p += 1;
        }
        Some(p)
    }

    fn scan_stop(&self, start: usize, end: usize, stop: &str) -> usize {
        let mut p = start;
        while p < end && !stop.encode_utf16().any(|s| s == self.c(p)) {
            p += 1;
        }
        p
    }

    fn scan_escape(&self, start: usize, n: usize, first: u16) -> Parse<usize> {
        let p = start;
        if first == unit('%') {
            if p + 3 <= n
                && uri_match(self.c(p + 1), L_HEX, H_HEX)
                && uri_match(self.c(p + 2), L_HEX, H_HEX)
            {
                return Ok(p + 3);
            }
            return Err(());
        }
        // An "other" character: non-ASCII, neither a space nor a control.
        let other = first > 128
            && !as_char(first).is_some_and(java_is_space_char)
            && !(0x80..=0x9F).contains(&first);
        Ok(if other { p + 1 } else { p })
    }

    fn scan_mask(&self, start: usize, n: usize, low: u64, high: u64) -> Parse<usize> {
        let mut p = start;
        while p < n {
            let c = self.c(p);
            if uri_match(c, low, high) {
                p += 1;
                continue;
            }
            if low & L_ESCAPED != 0 {
                let q = self.scan_escape(p, n, c)?;
                if q > p {
                    p = q;
                    continue;
                }
            }
            break;
        }
        Ok(p)
    }

    fn check_chars(&self, start: usize, end: usize, low: u64, high: u64) -> Parse<()> {
        if self.scan_mask(start, end, low, high)? < end {
            Err(())
        } else {
            Ok(())
        }
    }

    fn parse(mut self) -> Parse<ParsedUri> {
        let n = self.input.len();
        let p = self.scan_err_stop(0, n, "/?#", ":");
        let mut p = match p {
            Some(p) if self.at(p, n, ':') => {
                if p == 0 {
                    return Err(());
                }
                self.check_chars(0, 1, L_ALPHA, H_ALPHA)?;
                self.check_chars(1, p, L_SCHEME, H_SCHEME)?;
                self.scheme = true;
                let p = p + 1;
                if self.at(p, n, '/') {
                    self.parse_hierarchical(p, n)?
                } else {
                    let q = self.scan_stop(p, n, "#");
                    if q <= p {
                        return Err(());
                    }
                    self.check_chars(p, q, L_URIC, H_URIC)?;
                    q
                }
            }
            _ => self.parse_hierarchical(0, n)?,
        };
        if self.at(p, n, '#') {
            self.check_chars(p + 1, n, L_URIC, H_URIC)?;
            p = n;
        }
        if p < n {
            return Err(());
        }
        Ok(ParsedUri {
            scheme: self.scheme,
        })
    }

    fn parse_hierarchical(&mut self, start: usize, n: usize) -> Parse<usize> {
        let mut p = start;
        if self.at(p, n, '/') && self.at(p + 1, n, '/') {
            p += 2;
            let q = self.scan_stop(p, n, "/?#");
            if q > p {
                p = self.parse_authority(p, q)?;
            } else if q >= n {
                return Err(());
            }
        }
        let q = self.scan_stop(p, n, "?#");
        self.check_chars(p, q, L_PATH, H_PATH)?;
        p = q;
        if self.at(p, n, '?') {
            p += 1;
            let q = self.scan_stop(p, n, "#");
            self.check_chars(p, q, L_URIC, H_URIC)?;
            p = q;
        }
        Ok(p)
    }

    fn parse_authority(&mut self, start: usize, n: usize) -> Parse<usize> {
        let p = start;
        let server_chars = if self.scan_stop(p, n, "]") > p {
            self.scan_mask(p, n, L_SERVER_PERCENT, H_SERVER_PERCENT)? == n
        } else {
            self.scan_mask(p, n, L_SERVER, H_SERVER)? == n
        };
        let reg_chars = self.scan_mask(p, n, L_REG_NAME, H_REG_NAME)? == n;
        if reg_chars && !server_chars {
            return Ok(n);
        }
        // requireServerAuthority is false.
        let skip_parse_exception = reg_chars;
        let mut q = p;
        if server_chars {
            match self.parse_server(p, n, skip_parse_exception) {
                Ok(end) => {
                    if end < n {
                        if skip_parse_exception {
                            q = p;
                        } else {
                            return Err(());
                        }
                    } else {
                        q = end;
                    }
                }
                Err(()) => {
                    q = p;
                }
            }
        }
        if q < n {
            if reg_chars {
                // A registry-based authority.
            } else {
                return Err(());
            }
        }
        Ok(n)
    }

    fn parse_server(&mut self, start: usize, n: usize, skip_parse_exception: bool) -> Parse<usize> {
        let mut p = start;
        if let Some(q) = self.scan_err_stop(p, n, "/?#", "@")
            && self.at(q, n, '@')
        {
            self.check_chars(p, q, L_USERINFO, H_USERINFO)?;
            p = q + 1;
        }
        if self.at(p, n, '[') {
            p += 1;
            let q = self.scan_err_stop(p, n, "/?#", "]");
            match q {
                Some(q) if q > p && self.at(q, n, ']') => {
                    let r = self.scan_stop(p, q, "%");
                    if r > p {
                        self.parse_ipv6_reference(p, r)?;
                        if r + 1 == q {
                            return Err(());
                        }
                        self.check_chars(r + 1, q, L_SCOPE_ID, H_SCOPE_ID)?;
                    } else {
                        self.parse_ipv6_reference(p, q)?;
                    }
                    p = q + 1;
                }
                _ => return Err(()),
            }
        } else {
            let mut q = self.parse_ipv4_address(p, n);
            if q.is_none_or(|q| q <= p) {
                q = Some(self.parse_hostname(p, n, skip_parse_exception)?);
            }
            p = q.unwrap();
        }
        if self.at(p, n, ':') {
            p += 1;
            let q = self.scan_stop(p, n, "/");
            if q > p {
                self.check_chars(p, q, L_DIGIT, H_DIGIT)?;
                parse_int(&self.input[p..q])?;
                p = q;
            }
        } else if p < n && skip_parse_exception {
            return Ok(p);
        }
        if p < n {
            return Err(());
        }
        Ok(p)
    }

    /// `scanByte`: a decimal byte, or `start` when the digits exceed 255.
    fn scan_byte(&self, start: usize, n: usize) -> Parse<usize> {
        let p = start;
        let q = self.scan_mask(p, n, L_DIGIT, H_DIGIT)?;
        if q <= p {
            return Ok(q);
        }
        let mut i = p;
        loop {
            let j = self.scan_char(i, q, '0');
            if j > i {
                i = j;
            } else {
                break;
            }
        }
        let significant = q - i;
        if significant < 3 {
            return Ok(q);
        }
        if significant > 3 {
            return Ok(p);
        }
        if parse_int(&self.input[p..q])? > 255 {
            return Ok(p);
        }
        Ok(q)
    }

    /// `scanIPv4Address`: `Ok(None)` is Java's -1.
    fn scan_ipv4_address(&self, start: usize, n: usize, strict: bool) -> Parse<Option<usize>> {
        let mut p = start;
        let m = self.scan_mask(p, n, L_DIGIT | L_DOT, H_DIGIT | H_DOT)?;
        if m <= p || (strict && m != n) {
            return Ok(None);
        }
        let mut q = p;
        let complete = 'scan: {
            for index in 0..7 {
                q = if index % 2 == 0 {
                    self.scan_byte(p, m)?
                } else {
                    self.scan_char(p, m, '.')
                };
                if q <= p {
                    break 'scan false;
                }
                p = q;
            }
            q >= m
        };
        if complete {
            return Ok(Some(q));
        }
        if strict {
            return Err(());
        }
        Ok(None)
    }

    fn take_ipv4_address(&self, start: usize, n: usize) -> Parse<usize> {
        match self.scan_ipv4_address(start, n, true)? {
            Some(p) if p > start => Ok(p),
            _ => Err(()),
        }
    }

    fn parse_ipv4_address(&self, start: usize, n: usize) -> Option<usize> {
        let p = self.scan_ipv4_address(start, n, false).ok()??;
        if p > start && p < n && self.c(p) != unit(':') {
            return None;
        }
        Some(p)
    }

    fn parse_hostname(&self, start: usize, n: usize, skip_parse_exception: bool) -> Parse<usize> {
        let mut p = start;
        let mut last_label: Option<usize> = None;
        loop {
            let q = self.scan_mask(p, n, L_ALPHANUM, H_ALPHANUM)?;
            if q <= p {
                break;
            }
            last_label = Some(p);
            p = q;
            let q = self.scan_mask(p, n, L_ALPHANUM | L_DASH, H_ALPHANUM | H_DASH)?;
            if q > p {
                if self.c(q - 1) == unit('-') {
                    return Err(());
                }
                p = q;
            }
            let q = self.scan_char(p, n, '.');
            if q <= p {
                break;
            }
            p = q;
            if p >= n {
                break;
            }
        }
        if p < n && !self.at(p, n, ':') {
            if skip_parse_exception {
                return Ok(p);
            }
            return Err(());
        }
        let Some(l) = last_label else {
            return Err(());
        };
        if l > start && !uri_match(self.c(l), L_ALPHA, H_ALPHA) {
            return Err(());
        }
        Ok(p)
    }

    fn parse_ipv6_reference(&mut self, start: usize, n: usize) -> Parse<usize> {
        let mut p = start;
        let mut compressed_zeros = false;
        let q = self.scan_hex_seq(p, n)?;
        if q.is_some_and(|q| q > p) {
            p = q.unwrap();
            if self.at_str(p, n, "::") {
                compressed_zeros = true;
                p = self.scan_hex_post(p + 2, n)?;
            } else if self.at(p, n, ':') {
                p = self.take_ipv4_address(p + 1, n)?;
                self.ipv6_byte_count += 4;
            }
        } else if self.at_str(p, n, "::") {
            compressed_zeros = true;
            p = self.scan_hex_post(p + 2, n)?;
        }
        if p < n
            || self.ipv6_byte_count > 16
            || (!compressed_zeros && self.ipv6_byte_count < 16)
            || (compressed_zeros && self.ipv6_byte_count == 16)
        {
            return Err(());
        }
        Ok(p)
    }

    fn scan_hex_post(&mut self, start: usize, n: usize) -> Parse<usize> {
        let mut p = start;
        if p == n {
            return Ok(p);
        }
        match self.scan_hex_seq(p, n)? {
            Some(q) if q > p => {
                p = q;
                if self.at(p, n, ':') {
                    p += 1;
                    p = self.take_ipv4_address(p, n)?;
                    self.ipv6_byte_count += 4;
                }
            }
            _ => {
                p = self.take_ipv4_address(p, n)?;
                self.ipv6_byte_count += 4;
            }
        }
        Ok(p)
    }

    /// `scanHexSeq`: `Ok(None)` is Java's -1.
    fn scan_hex_seq(&mut self, start: usize, n: usize) -> Parse<Option<usize>> {
        let mut p = start;
        let q = self.scan_mask(p, n, L_HEX, H_HEX)?;
        if q <= p || self.at(q, n, '.') {
            return Ok(None);
        }
        if q > p + 4 {
            return Err(());
        }
        self.ipv6_byte_count += 2;
        p = q;
        while p < n {
            if !self.at(p, n, ':') || self.at(p + 1, n, ':') {
                break;
            }
            p += 1;
            let q = self.scan_mask(p, n, L_HEX, H_HEX)?;
            if q <= p {
                return Err(());
            }
            if self.at(q, n, '.') {
                p -= 1;
                break;
            }
            if q > p + 4 {
                return Err(());
            }
            self.ipv6_byte_count += 2;
            p = q;
        }
        Ok(Some(p))
    }
}

// ---- java.net.URL ----

/// The fields of a parsed `URL`, as `toExternalForm` reads them.
struct Url {
    protocol: String,
    authority: Option<Vec<u16>>,
    path: Option<Vec<u16>>,
    query: Option<Vec<u16>>,
    reference: Option<Vec<u16>>,
}

impl Url {
    /// `URLStreamHandler.toExternalForm`; no built-in handler overrides it.
    fn external_form(&self) -> String {
        let mut out: Vec<u16> = self.protocol.encode_utf16().collect();
        out.push(unit(':'));
        if let Some(authority) = self.authority.as_ref().filter(|a| !a.is_empty()) {
            out.extend("//".encode_utf16());
            out.extend(authority);
        }
        if let Some(path) = &self.path {
            out.extend(path);
        }
        if let Some(query) = &self.query {
            out.push(unit('?'));
            out.extend(query);
        }
        if let Some(reference) = &self.reference {
            out.push(unit('#'));
            out.extend(reference);
        }
        String::from_utf16_lossy(&out)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Handler {
    /// `URLStreamHandler.parseURL` as is: `ftp`, `http`, `https`, `jmod`, `jrt`.
    Default,
    File,
    Jar,
    Mailto,
}

fn handler_for(protocol: &str) -> Option<Handler> {
    match protocol {
        "ftp" | "http" | "https" | "jmod" | "jrt" => Some(Handler::Default),
        "file" => Some(Handler::File),
        "jar" => Some(Handler::Jar),
        "mailto" => Some(Handler::Mailto),
        _ => None,
    }
}

/// Java `String.regionMatches(true, offset, other, 0, other.length())` for an ASCII `other`.
fn region_matches_ignore_case(s: Units<'_>, offset: usize, other: &str) -> bool {
    let other: Vec<u16> = other.encode_utf16().collect();
    offset + other.len() <= s.len()
        && s[offset..offset + other.len()]
            .iter()
            .zip(&other)
            .all(|(&a, &b)| {
                a == b
                    || as_char(a).is_some_and(|a| {
                        let b = char::from_u32(u32::from(b)).unwrap();
                        a.to_uppercase().eq(b.to_uppercase())
                            || a.to_lowercase().eq(b.to_lowercase())
                    })
            })
}

/// `URL.isValidProtocol`, on the lowercased protocol.
fn is_valid_protocol(protocol: &[u16]) -> bool {
    let Some((&first, rest)) = protocol.split_first() else {
        return false;
    };
    as_char(first).is_some_and(java_is_letter)
        && rest.iter().all(|&u| {
            u == unit('.')
                || u == unit('+')
                || u == unit('-')
                || as_char(u).is_some_and(java_is_letter_or_digit)
        })
}

/// `new URL(null, spec, null)`.
fn parse_url(spec: Units<'_>) -> Parse<Url> {
    let mut limit = spec.len();
    while limit > 0 && spec[limit - 1] <= unit(' ') {
        limit -= 1;
    }
    let mut start = 0;
    while start < limit && spec[start] <= unit(' ') {
        start += 1;
    }
    if region_matches_ignore_case(spec, start, "url:") {
        start += 4;
    }
    let a_ref = start < spec.len() && spec[start] == unit('#');
    let mut protocol = None;
    if !a_ref {
        let mut i = start;
        while i < limit && spec[i] != unit('/') {
            if spec[i] == unit(':') {
                // `lowerCaseProtocol`: `toLowerCase(Locale.ROOT)`.
                let name = String::from_utf16(&spec[start..i])
                    .map_err(|_| ())?
                    .to_lowercase();
                let lowered: Vec<u16> = name.encode_utf16().collect();
                if is_valid_protocol(&lowered) {
                    protocol = Some(name);
                    start = i + 1;
                }
                break;
            }
            i += 1;
        }
    }
    let protocol = protocol.ok_or(())?;
    let handler = handler_for(&protocol).ok_or(())?;

    let mut reference = None;
    if let Some(i) = index_of(spec, '#', start) {
        if i + 1 > limit {
            return Err(());
        }
        reference = Some(spec[i + 1..limit].to_vec());
        limit = i;
    }

    match handler {
        Handler::Default => parse_url_default(&protocol, spec, start, limit, reference),
        Handler::File => {
            if cfg!(windows) {
                let replaced: Vec<u16> = spec
                    .iter()
                    .map(|&u| if u == unit('\\') { unit('/') } else { u })
                    .collect();
                parse_url_default(&protocol, &replaced, start, limit, reference)
            } else {
                parse_url_default(&protocol, spec, start, limit, reference)
            }
        }
        Handler::Mailto => {
            let file = if start < limit {
                spec[start..limit].to_vec()
            } else {
                Vec::new()
            };
            let blank = file
                .iter()
                .all(|&u| as_char(u).is_some_and(java_is_whitespace));
            if blank {
                return Err(());
            }
            // The handler passes no reference, so a `#...` is dropped.
            set_url_file(&protocol, Some(&file), None)
        }
        Handler::Jar => parse_url_jar(spec, start, limit),
    }
}

/// `URLStreamHandler.parseURL` without a context URL.
fn parse_url_default(
    protocol: &str,
    spec: Units<'_>,
    mut start: usize,
    mut limit: usize,
    reference: Option<Vec<u16>>,
) -> Parse<Url> {
    let mut spec = spec;
    let mut authority: Option<Vec<u16>> = None;
    let mut user_info: Option<Vec<u16>> = None;
    let mut host: Option<Vec<u16>> = None;
    let mut port: i32 = -1;
    let mut path: Option<Vec<u16>> = None;
    let mut query: Option<Vec<u16>> = None;
    let mut query_only = false;

    if start < limit {
        let query_start = index_of(spec, '?', 0);
        query_only = query_start == Some(start);
        if let Some(q) = query_start
            && q < limit
        {
            query = Some(spec[q + 1..limit].to_vec());
            limit = q;
            spec = &spec[..q];
        }
    }

    let slash = unit('/');
    let is_unc_name = start + 4 <= limit && spec[start..start + 4].iter().all(|&u| u == slash);
    if !is_unc_name && start + 2 <= limit && spec[start] == slash && spec[start + 1] == slash {
        start += 2;
        let mut i = index_of(spec, '/', start).filter(|&i| i <= limit);
        if i.is_none() {
            i = index_of(spec, '?', start).filter(|&i| i <= limit);
        }
        let i = i.unwrap_or(limit);
        let auth = spec[start..i].to_vec();
        host = Some(auth.clone());
        if let Some(at) = index_of(&auth, '@', 0) {
            if Some(at) != last_index_of(&auth, '@') {
                user_info = None;
                host = None;
            } else {
                user_info = Some(auth[..at].to_vec());
                host = Some(auth[at + 1..].to_vec());
            }
        }
        if let Some(h) = host.take() {
            if h.first() == Some(&unit('[')) {
                let close = index_of(&h, ']', 0).filter(|&c| c > 2).ok_or(())?;
                if !is_ipv6_literal_address(&h[1..close]) {
                    return Err(());
                }
                port = -1;
                if h.len() > close + 1 {
                    if h[close + 1] != unit(':') {
                        return Err(());
                    }
                    if h.len() > close + 2 {
                        port = parse_int(&h[close + 2..])?;
                    }
                }
                host = Some(h[..close + 1].to_vec());
            } else {
                port = -1;
                match index_of(&h, ':', 0) {
                    Some(colon) => {
                        if h.len() > colon + 1 {
                            port = parse_int(&h[colon + 1..])?;
                        }
                        host = Some(h[..colon].to_vec());
                    }
                    None => host = Some(h),
                }
            }
        } else {
            host = Some(Vec::new());
        }
        if port < -1 {
            return Err(());
        }
        start = i;
        if !auth.is_empty() {
            path = Some(Vec::new());
        }
        authority = Some(auth);
    }

    let host = host.unwrap_or_default();

    if start < limit {
        let spec_str = &spec[start..limit];
        if spec[start] == slash {
            path = Some(spec_str.to_vec());
        } else {
            // `URLStreamHandler.parseURL` also has a relative-path branch, which needs a
            // context URL; this parser never passes one, and `path` is only ever the empty
            // authority path above.
            let mut p = Vec::new();
            if authority.is_some() {
                p.push(slash);
            }
            p.extend(spec_str);
            path = Some(p);
        }
    } else if query_only && let Some(p) = &path {
        path = Some(match last_index_of(p, '/') {
            None => vec![slash],
            Some(ind) => p[..ind + 1].to_vec(),
        });
    }
    let path = path.unwrap_or_default();

    set_url(
        protocol,
        Some(&host),
        authority,
        user_info,
        Some(path),
        query,
        reference,
    )
}

/// `URLStreamHandler.setURL(u, protocol, host, port, file, ref)` with an empty host, as the
/// `jar` and `mailto` handlers call it: the file splits at its last `?`.
fn set_url_file(protocol: &str, file: Option<&[u16]>, reference: Option<Vec<u16>>) -> Parse<Url> {
    let (path, query) = match file {
        None => (None, None),
        Some(file) => match last_index_of(file, '?') {
            Some(q) => (Some(file[..q].to_vec()), Some(file[q + 1..].to_vec())),
            None => (Some(file.to_vec()), None),
        },
    };
    set_url(protocol, Some(&[]), None, None, path, query, reference)
}

/// `URLStreamHandler.setURL` with early URL parsing: built-in handlers check the host, user
/// info, and authority.
fn set_url(
    protocol: &str,
    host: Option<&[u16]>,
    authority: Option<Vec<u16>>,
    user_info: Option<Vec<u16>>,
    path: Option<Vec<u16>>,
    query: Option<Vec<u16>>,
    reference: Option<Vec<u16>>,
) -> Parse<Url> {
    if let Some(host) = host {
        check_host(host)?;
    }
    if let Some(user_info) = &user_info
        && ip_scan(user_info, L_EXCLUDE & !L_COLON, H_EXCLUDE & !H_COLON, false).is_some()
    {
        return Err(());
    }
    if let Some(authority) = &authority
        && ip_scan(
            authority,
            L_EXCLUDE & !L_AUTH_DELIMS,
            H_EXCLUDE & !H_AUTH_DELIMS,
            false,
        )
        .is_some()
    {
        return Err(());
    }
    Ok(Url {
        protocol: protocol.to_owned(),
        authority,
        path,
        query,
        reference,
    })
}

/// The `jar` handler without a context URL: only an absolute `jar:...!/...` whose inner URL
/// parses.
fn parse_url_jar(spec: Units<'_>, start: usize, limit: usize) -> Parse<Url> {
    let ref_pos = index_of(spec, '#', limit);
    let ref_only = ref_pos == Some(start);
    let reference = ref_pos.map(|r| spec[r + 1..].to_vec());
    // `absoluteSpec` looks at the untrimmed spec.
    let absolute = region_matches_ignore_case(spec, 0, "jar:");
    let spec = &spec[start..limit];
    if region_matches_ignore_case(spec, 0, "jar:") {
        // `checkNestedProtocol`: nested jar URLs are refused.
        return Err(());
    }
    // Without a context URL the file starts out null.
    let mut file = None;
    if absolute {
        let bang_slash = index_of_bang_slash(spec).ok_or(())?;
        parse_url(&spec[..bang_slash - 1])?;
        file = Some(spec);
    } else if !ref_only {
        // `parseContextSpec` reads the context URL's file, which is null here.
        return Err(());
    }
    set_url_file("jar", file, reference)
}

/// `jar.Handler.indexOfBangSlash`: just past the last `!/`.
fn index_of_bang_slash(spec: Units<'_>) -> Option<usize> {
    (0..spec.len().saturating_sub(1))
        .rev()
        .find(|&i| spec[i] == unit('!') && spec[i + 1] == unit('/'))
        .map(|i| i + 1)
}

// ---- sun.net.util.IPAddressUtil ----

const L_NON_PRINTABLE: u64 = 0xffffffff;
const H_NON_PRINTABLE: u64 = 0x8000000000000000;
const L_EXCLUDE: u64 = 0x84008008ffffffff;
const H_EXCLUDE: u64 = 0x8000000038000001;
const L_EXCLUDED_DELIMS: u64 = 0x5000000500000000;
const H_UNWISE: u64 = 0x3800000178000000;
const L_COLON: u64 = 0x400000000000000;
const H_COLON: u64 = 0;
const L_SLASH: u64 = 0x800000000000;
const H_BACKSLASH: u64 = 0x10000000;
const L_AUTH_DELIMS: u64 = 0x400000000000000;
const H_AUTH_DELIMS: u64 = 0x28000001;
const H_IPV6_DELIMS: u64 = 0x28000000;
const L_FRAGMENT: u64 = 0x0000000800000000;
const L_QUERY: u64 = 0x8000000000000000;
/// `MASKS.L_HOSTNAME_MASK` and `H_HOSTNAME_MASK` with early parsing.
const L_HOSTNAME: u64 = L_NON_PRINTABLE | L_SLASH | L_EXCLUDED_DELIMS;
const H_HOSTNAME: u64 = H_NON_PRINTABLE | H_UNWISE;
/// `MASKS.L_SCOPE_MASK` and `H_SCOPE_MASK` with early parsing.
const L_SCOPE: u64 = L_NON_PRINTABLE | L_SLASH | L_FRAGMENT | L_QUERY;
const H_SCOPE: u64 = H_NON_PRINTABLE | H_IPV6_DELIMS | H_BACKSLASH;
/// `IPAddressUtil.OTHERS`: look-alikes of URL delimiters.
const OTHERS: [u16; 17] = [
    8263, 8264, 8265, 8448, 8449, 8453, 8454, 10868, 65109, 65110, 65119, 65131, 65283, 65295,
    65306, 65311, 65312,
];

/// `IPAddressUtil.scan`: the first character in the class (or, with `others`, one of
/// [`OTHERS`]).
fn ip_scan(s: Units<'_>, low: u64, high: u64, others: bool) -> Option<usize> {
    s.iter().position(|&c| {
        let in_mask = match c {
            0..=63 => (1u64 << c) & low != 0,
            64..=127 => (1u64 << (c - 64)) & high != 0,
            _ => false,
        };
        in_mask || (others && OTHERS.contains(&c))
    })
}

/// `IPAddressUtil.checkHost`.
fn check_host(host: &[u16]) -> Parse<()> {
    if host.first() == Some(&unit('[')) && host.last() == Some(&unit(']')) && host.len() >= 2 {
        let inner = &host[1..host.len() - 1];
        if !is_ipv6_literal_address(inner) {
            return Err(());
        }
        if let Some(percent) = index_of(inner, '%', 0)
            && ip_scan(&inner[percent..], L_SCOPE, H_SCOPE, false).is_some()
        {
            return Err(());
        }
        return Ok(());
    }
    if ip_scan(host, L_EXCLUDE | L_HOSTNAME, H_EXCLUDE | H_HOSTNAME, true).is_some() {
        return Err(());
    }
    Ok(())
}

/// `IPAddressUtil.parseAsciiDigit`.
fn ascii_digit(c: u16, radix: u32) -> Option<u32> {
    char::from_u32(u32::from(c))
        .filter(char::is_ascii)
        .and_then(|c| c.to_digit(radix))
}

/// `IPAddressUtil.isIPv6LiteralAddress` (`textToNumericFormatV6(src) != null`).
fn is_ipv6_literal_address(src: Units<'_>) -> bool {
    if src.len() < 2 {
        return false;
    }
    let mut length = src.len();
    let percent = index_of(src, '%', 0);
    if percent == Some(src.len() - 1) {
        return false;
    }
    if let Some(p) = percent {
        length = p;
    }
    let mut colonp: Option<usize> = None;
    let mut i = 0;
    let mut j = 0;
    if src[i] == unit(':') {
        i += 1;
        if src[i] != unit(':') {
            return false;
        }
    }
    let mut curtok = i;
    let mut saw_xdigit = false;
    let mut val: u32 = 0;
    while i < length {
        let ch = src[i];
        i += 1;
        if let Some(digit) = ascii_digit(ch, 16) {
            val = (val << 4) | digit;
            if val > 0xffff {
                return false;
            }
            saw_xdigit = true;
            continue;
        }
        if ch == unit(':') {
            curtok = i;
            if !saw_xdigit {
                if colonp.is_some() {
                    return false;
                }
                colonp = Some(j);
                continue;
            } else if i == length {
                return false;
            }
            if j + 2 > 16 {
                return false;
            }
            j += 2;
            saw_xdigit = false;
            val = 0;
            continue;
        }
        if ch == unit('.') && j + 4 <= 16 {
            let ia4 = &src[curtok..length];
            if ia4.iter().filter(|&&u| u == unit('.')).count() != 3 || !is_ipv4_literal(ia4) {
                return false;
            }
            j += 4;
            saw_xdigit = false;
            break;
        }
        return false;
    }
    if saw_xdigit {
        if j + 2 > 16 {
            return false;
        }
        j += 2;
    }
    if colonp.is_some() {
        if j == 16 {
            return false;
        }
        j = 16;
    }
    j == 16
}

/// `IPAddressUtil.textToNumericFormatV4(src) != null`.
fn is_ipv4_literal(src: Units<'_>) -> bool {
    if src.is_empty() || src.len() > 15 {
        return false;
    }
    let mut value: u64 = 0;
    let mut current_byte = 0;
    let mut new_octet = true;
    for &c in src {
        if c == unit('.') {
            if new_octet || value > 0xff || current_byte == 3 {
                return false;
            }
            current_byte += 1;
            value = 0;
            new_octet = true;
        } else {
            let Some(digit) = ascii_digit(c, 10) else {
                return false;
            };
            value = value * 10 + u64::from(digit);
            new_octet = false;
        }
    }
    !new_octet && value < (1u64 << ((4 - current_byte) * 8))
}

#[cfg(test)]
mod tests {
    use super::{is_valid_url, url_to_string};

    /// `URL.of` re-parses the spec after a `url:` prefix as a URI before building the URL, so a
    /// spec whose remainder is not a URI is invalid even though the URL constructor accepts it.
    /// Every value here is checked against JBR 25.0.4.1.
    #[test]
    fn url_prefix_requires_a_parseable_inner_uri() {
        assert!(!is_valid_url("url:http:"));
        assert!(!is_valid_url("URL:https://"));
        assert!(!is_valid_url("url:http:#f"));
        assert!(!is_valid_url("url:http://a/b[c]"));
        assert!(!is_valid_url("url:file:/x[y]"));
        assert!(is_valid_url("url:http://example.com/u"));
        assert!(is_valid_url("URL:https://example.com"));
        // The URL build itself is unaffected: only `isValidUrl` re-parses.
        assert_eq!(url_to_string("url:http:").as_deref(), Some("http:"));
        assert_eq!(
            url_to_string("url:http://a/b[c]").as_deref(),
            Some("http://a/b[c]")
        );
    }
}
