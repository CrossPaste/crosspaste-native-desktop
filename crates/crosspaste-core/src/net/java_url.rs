//! `DesktopUrlUtils.isValidUrl`: whether the desktop app accepts a string as a URL, which
//! `GenerateUrlPlugin` uses to add a URL item next to a text one.
//!
//! The desktop rule is that `java.net.URI(value).toURL()` does not throw. This module implements
//! that rule from the documents the classes follow — RFC 2396's `URI-reference` grammar, RFC 2732
//! IP-literal hosts, and the contract of `java.net.URI`, `java.net.URL`, `URLStreamHandler`, and
//! the JVM's built-in protocol handlers — and, where those leave room, from the JVM's observable
//! answers. The character classes below are the RFC productions by name; the module reuses
//! neither JDK source text nor its bit masks. `kotlin_pasteboard_golden.json` `urls` pins the
//! answers.
//!
//! CrossPaste ships JBR 25 with `jdk.net.url.delayParsing=false`, so the URL layer validates the
//! host, the user info, and the authority while parsing. Only protocols with a handler built into
//! the JVM are accepted (`file`, `ftp`, `http`, `https`, `jar`, `jmod`, `jrt`, `mailto`); a
//! handler a library registers at run time would accept more.

use crate::text::{
    java_decimal_digit, java_is_letter, java_is_letter_or_digit, java_is_space_char,
    java_is_whitespace,
};

/// `DesktopUrlUtils.isValidUrl`.
pub fn is_valid_url(value: &str) -> bool {
    let spec: Vec<char> = value.chars().collect();
    // `URI(value)` must parse, and `URI.toURL()` requires an absolute URI.
    if !uri_parses(&spec) {
        return false;
    }
    // `URL.of` re-parses a `url:` URI's remainder before building the URL, so a `url:` spec whose
    // remainder is not a URI is rejected even when the URL constructor itself would take it.
    if region_matches_ignore_case(&spec, 0, "url:") && !uri_parses(&spec[4..]) {
        return false;
    }
    url_accepts(&spec)
}

// ---- RFC 2396 character classes ----

fn is_alpha(c: char) -> bool {
    c.is_ascii_alphabetic()
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

fn is_alphanum(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn is_hex_digit(c: char) -> bool {
    c.is_ascii_hexdigit()
}

/// `mark = "-" | "_" | "." | "!" | "~" | "*" | "'" | "(" | ")"`.
fn is_mark(c: char) -> bool {
    matches!(c, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')')
}

/// `unreserved = alphanum | mark`.
fn is_unreserved(c: char) -> bool {
    is_alphanum(c) || is_mark(c)
}

/// `reserved = ";" | "/" | "?" | ":" | "@" | "&" | "=" | "+" | "$" | ","`, plus the `"["` and
/// `"]"` of an RFC 2732 IP-literal.
fn is_reserved(c: char) -> bool {
    matches!(
        c,
        ';' | '/' | '?' | ':' | '@' | '&' | '=' | '+' | '$' | ',' | '[' | ']'
    )
}

/// `uric = reserved | unreserved | escaped`.
fn is_uric(c: char) -> bool {
    is_unreserved(c) || is_reserved(c)
}

/// `pchar = unreserved | escaped | ":" | "@" | "&" | "=" | "+" | "$" | ","`.
fn is_pchar(c: char) -> bool {
    is_unreserved(c) || matches!(c, ':' | '@' | '&' | '=' | '+' | '$' | ',')
}

/// A path character: `pchar | "/"` plus the `";"` of `param`.
fn is_path_char(c: char) -> bool {
    is_pchar(c) || matches!(c, ';' | '/')
}

/// `userinfo = *( unreserved | escaped | ";" | ":" | "&" | "=" | "+" | "$" | "," )`.
fn is_userinfo_char(c: char) -> bool {
    is_unreserved(c) || matches!(c, ';' | ':' | '&' | '=' | '+' | '$' | ',')
}

/// `reg_name = 1*( unreserved | escaped | "$" | "," | ";" | ":" | "@" | "&" | "=" | "+" )`.
fn is_reg_name_char(c: char) -> bool {
    is_unreserved(c) || matches!(c, '$' | ',' | ';' | ':' | '@' | '&' | '=' | '+')
}

/// The host of a server-based authority: this is not a grammar production, it is the class that
/// decides whether an authority is read as server-based or as a registry name.
fn is_server_host_char(c: char) -> bool {
    is_userinfo_char(c) || is_alphanum(c) || matches!(c, '-' | '.' | ':' | '@' | '[' | ']')
}

/// `scope_id = alphanum | "_" | "."` (RFC 2732, as the JVM reads it).
fn is_scope_id_char(c: char) -> bool {
    is_alphanum(c) || matches!(c, '_' | '.')
}

/// `scheme = alpha *( alpha | digit | "+" | "-" | "." )`.
fn is_scheme_char(c: char) -> bool {
    is_alphanum(c) || matches!(c, '+' | '-' | '.')
}

/// An "other" character: RFC 2396 lets it stand for an escape pair when it is not a space
/// character and not a control character. U+0080..U+009F are the C1 controls.
fn is_other(c: char) -> bool {
    let code = c as u32;
    code > 128 && !java_is_space_char(c) && !(0x80..=0x9F).contains(&code)
}

// ---- scanning ----

/// Scans a component from `from` to `to`, stopping at the first character the component does not
/// allow. With `escaped`, `%XX` pairs and "other" characters are allowed too; a malformed escape
/// pair is a syntax error rather than a stop.
fn scan_component(
    spec: &[char],
    from: usize,
    to: usize,
    allows: fn(char) -> bool,
    escaped: bool,
) -> Result<usize, ()> {
    let mut i = from;
    while i < to {
        let c = spec[i];
        if allows(c) {
            i += 1;
            continue;
        }
        if escaped {
            if c == '%' {
                if i + 2 < to && is_hex_digit(spec[i + 1]) && is_hex_digit(spec[i + 2]) {
                    i += 3;
                    continue;
                }
                return Err(());
            }
            if is_other(c) {
                i += 1;
                continue;
            }
        }
        break;
    }
    Ok(i)
}

/// Whether the whole interval is one component.
fn component_ok(
    spec: &[char],
    from: usize,
    to: usize,
    allows: fn(char) -> bool,
    escaped: bool,
) -> Option<()> {
    (scan_component(spec, from, to, allows, escaped).ok()? == to).then_some(())
}

fn position(
    spec: &[char],
    from: usize,
    to: usize,
    is_match: impl Fn(char) -> bool,
) -> Option<usize> {
    (from..to).find(|&i| is_match(spec[i]))
}

fn position_or_end(
    spec: &[char],
    from: usize,
    to: usize,
    is_match: impl Fn(char) -> bool,
) -> usize {
    position(spec, from, to, is_match).unwrap_or(to)
}

/// Java `String.regionMatches(true, ..)` against an ASCII needle. Only `url:` and `jar:` use it,
/// whose letters have no Unicode case-folding look-alikes.
fn region_matches_ignore_case(spec: &[char], from: usize, needle: &str) -> bool {
    let needle: Vec<char> = needle.chars().collect();
    from + needle.len() <= spec.len()
        && spec[from..from + needle.len()]
            .iter()
            .zip(&needle)
            .all(|(&a, &b)| {
                a == b
                    || a.to_uppercase().eq(b.to_uppercase())
                    || a.to_lowercase().eq(b.to_lowercase())
            })
}

// ---- URI syntax ----

/// Whether the string is a well-formed `URI-reference`, and whether it carries a scheme.
fn uri_well_formed(spec: &[char]) -> Option<bool> {
    let n = spec.len();
    let mut index = 0;
    let mut has_scheme = false;
    if let Some(colon) = position(spec, 0, n, |c| matches!(c, ':' | '/' | '?' | '#'))
        && spec[colon] == ':'
    {
        // `scheme = alpha *( alpha | digit | "+" | "-" | "." )`
        if colon == 0 || !is_alpha(spec[0]) {
            return None;
        }
        for &c in &spec[1..colon] {
            if !is_scheme_char(c) {
                return None;
            }
        }
        has_scheme = true;
        index = colon + 1;
    }
    index = if !has_scheme {
        hierarchical_tail(spec, 0)?
    } else if spec.get(index) == Some(&'/') {
        hierarchical_tail(spec, index)?
    } else {
        opaque_tail(spec, index)?
    };
    if index < n {
        if spec[index] != '#' {
            return None;
        }
        component_ok(spec, index + 1, n, is_uric, true)?;
        index = n;
    }
    (index == n).then_some(has_scheme)
}

fn uri_parses(spec: &[char]) -> bool {
    uri_well_formed(spec) == Some(true)
}

/// `[ "//" authority ] path [ "?" query ]`, returning where the query (or path) ends.
fn hierarchical_tail(spec: &[char], start: usize) -> Option<usize> {
    let n = spec.len();
    let mut index = start;
    if spec.get(index) == Some(&'/') && spec.get(index + 1) == Some(&'/') {
        index += 2;
        let endif = position_or_end(spec, index, n, |c| matches!(c, '/' | '?' | '#'));
        if endif > index {
            authority_ok(spec, index, endif)?;
        } else if endif == n {
            // `//` with nothing after it: an authority is required.
            return None;
        }
        index = endif;
    }
    let path_end = position_or_end(spec, index, n, |c| matches!(c, '?' | '#'));
    component_ok(spec, index, path_end, is_path_char, true)?;
    if path_end < n && spec[path_end] == '?' {
        let query_end = position_or_end(spec, path_end + 1, n, |c| c == '#');
        component_ok(spec, path_end + 1, query_end, is_uric, true)?;
        return Some(query_end);
    }
    Some(path_end)
}

/// `1*uric`, for a URI without an authority.
fn opaque_tail(spec: &[char], start: usize) -> Option<usize> {
    let end = position_or_end(spec, start, spec.len(), |c| c == '#');
    if end == start {
        return None;
    }
    component_ok(spec, start, end, is_uric, true)?;
    Some(end)
}

/// RFC 2396 allows an authority to be server-based (userinfo, host, port) or registry-based. The
/// JVM tries the server form when the authority is spelled like one and falls back to the
/// registry form when that parse fails, so a host it rejects — a trailing hyphen, a numeric last
/// label, a bare IPv4-like string — still passes as a registry name.
fn authority_ok(spec: &[char], start: usize, end: usize) -> Option<()> {
    let has_bracket = spec[start..end].contains(&']');
    let server_class = if has_bracket {
        // Inside an IP-literal, `%` starts the scope id, so it is a literal there, not an escape.
        scan_component(spec, start, end, is_server_host_char_or_percent, true).ok()? == end
    } else {
        scan_component(spec, start, end, is_server_host_char, true).ok()? == end
    };
    let registry_class = scan_component(spec, start, end, is_reg_name_char, true).ok()? == end;
    if !server_class {
        return registry_class.then_some(());
    }
    if server_form(spec, start, end).is_some() {
        return Some(());
    }
    registry_class.then_some(())
}

fn is_server_host_char_or_percent(c: char) -> bool {
    is_server_host_char(c) || c == '%'
}

/// `[ userinfo "@" ] host [ ":" port ]`, which must consume the whole authority. The JVM can
/// return a partial position here when the registry form is still available; its callers then
/// fall back to the registry form, which [`authority_ok`] handles, so the strict form is enough.
fn server_form(spec: &[char], start: usize, end: usize) -> Option<usize> {
    let mut index = start;
    if let Some(at) = position(spec, index, end, |c| c == '@') {
        component_ok(spec, index, at, is_userinfo_char, true)?;
        index = at + 1;
    }
    index = if spec.get(index) == Some(&'[') {
        ip_literal_end(spec, index, end)?
    } else {
        host_end(spec, index, end)?
    };
    if spec.get(index) == Some(&':') {
        // An empty port is allowed at the end of the authority.
        let port_start = index + 1;
        index = port_start;
        let port_end = position_or_end(spec, port_start, end, |c| c == '/');
        if port_end > port_start {
            component_ok(spec, port_start, port_end, is_digit, false)?;
            port_number(&spec[port_start..port_end])?;
            index = port_end;
        }
    }
    (index == end).then_some(end)
}

/// `IP-literal = "[" IPv6address [ "%" scope_id ] "]"` (RFC 2732; no `IPvFuture` here).
fn ip_literal_end(spec: &[char], open: usize, end: usize) -> Option<usize> {
    let close = position(spec, open + 1, end, |c| c == ']')?;
    if close <= open + 1 {
        return None;
    }
    if let Some(percent) = position(spec, open + 1, close, |c| c == '%') {
        if percent == open + 1 || percent + 1 == close {
            return None;
        }
        ipv6_address(&spec[open + 1..percent])?;
        component_ok(spec, percent + 1, close, is_scope_id_char, false)?;
    } else {
        ipv6_address(&spec[open + 1..close])?;
    }
    Some(close + 1)
}

/// A hostname, an IPv4 address, or the start of an IPv4 address followed by `:`.
fn host_end(spec: &[char], start: usize, end: usize) -> Option<usize> {
    if let Some(address_end) = ipv4_address_end(spec, start, end) {
        // A bare IPv4 address is only a host when the authority continues with the port.
        if address_end > start && (address_end == end || spec[address_end] == ':') {
            return Some(address_end);
        }
    }
    hostname_end(spec, start, end)
}

/// `IPv4address = dec-octet "." dec-octet "." dec-octet "." dec-octet`, where the JVM allows at
/// most three digits per octet and accepts leading zeros.
fn ipv4_address_end(spec: &[char], start: usize, end: usize) -> Option<usize> {
    let run_end = position_or_end(spec, start, end, |c| !(is_digit(c) || c == '.'));
    if run_end == start {
        return None;
    }
    let mut index = start;
    for octet in 0..4 {
        index = octet_end(spec, index, run_end)?;
        if octet < 3 {
            if index >= run_end || spec[index] != '.' {
                return None;
            }
            index += 1;
        }
    }
    (index >= run_end).then_some(index)
}

/// One `dec-octet` of at most three digits and at most 255, returning where it ends.
fn octet_end(spec: &[char], start: usize, limit: usize) -> Option<usize> {
    let digits_end = position_or_end(spec, start, limit, |c| !is_digit(c));
    if digits_end == start {
        return None;
    }
    let digits = &spec[start..digits_end];
    let first_significant = digits
        .iter()
        .position(|&c| c != '0')
        .unwrap_or(digits.len());
    match digits.len() - first_significant {
        0..=2 => Some(digits_end),
        3 => {
            let value: u32 = digits[first_significant..]
                .iter()
                .fold(0, |value, &c| value * 10 + u32::from(c as u8 - b'0'));
            (value <= 255).then_some(digits_end)
        }
        _ => None,
    }
}

/// `hostname = *( domainlabel "." ) toplabel [ "." ]`, with the JVM's rule that a label may not
/// end with `-` and that a last label after the first one must start with a letter.
fn hostname_end(spec: &[char], start: usize, end: usize) -> Option<usize> {
    let mut index = start;
    let mut last_label = None;
    while index < end {
        let label_start = index;
        let label_end = position_or_end(spec, index, end, |c| !is_alphanum(c));
        if label_end == label_start {
            break;
        }
        last_label = Some(label_start);
        let dash_end = position_or_end(spec, label_end, end, |c| !(is_alphanum(c) || c == '-'));
        if dash_end > label_end {
            if spec[dash_end - 1] == '-' {
                return None;
            }
            index = dash_end;
        } else {
            index = label_end;
        }
        if index < end && spec[index] == '.' {
            index += 1;
        } else {
            break;
        }
    }
    let last_label = last_label?;
    if index < end && spec[index] != ':' {
        return None;
    }
    if last_label > start && !is_alpha(spec[last_label]) {
        return None;
    }
    Some(index)
}

/// An IPv6 address per RFC 2373 §2.2, with the JVM's acceptance rules: any number of leading
/// zeros, at most four hex digits per group, `::` compressing at most seven groups, and an IPv4
/// address only as the final two groups.
fn ipv6_address(address: &[char]) -> Option<()> {
    // The shortest address is "::".
    if address.len() < 2 {
        return None;
    }
    let double_colon =
        (0..address.len().saturating_sub(1)).find(|&i| address[i] == ':' && address[i + 1] == ':');
    match double_colon {
        Some(at) => {
            let left = &address[..at];
            let right = &address[at + 2..];
            let left_bytes = ipv6_groups(left, false)?;
            let right_bytes = ipv6_groups(right, true)?;
            (left_bytes + right_bytes < 16).then_some(())
        }
        None => (ipv6_groups(address, true)? == 16).then_some(()),
    }
}

/// The bytes a colon-separated group list stands for: two per hex group, four for the trailing
/// IPv4 address. An empty part is zero groups; any other part must split into non-empty groups.
fn ipv6_groups(part: &[char], allow_ipv4: bool) -> Option<usize> {
    if part.is_empty() {
        return Some(0);
    }
    let mut bytes = 0;
    let mut index = 0;
    loop {
        let group_end = position_or_end(part, index, part.len(), |c| c == ':');
        let group = &part[index..group_end];
        if group.is_empty() {
            return None;
        }
        let last_group = group_end == part.len();
        if group.contains(&'.') {
            if !(allow_ipv4 && last_group) {
                return None;
            }
            ipv4_literal(group)?;
            bytes += 4;
        } else {
            if group.len() > 4 || !group.iter().all(|&c| is_hex_digit(c)) {
                return None;
            }
            bytes += 2;
        }
        if last_group {
            return Some(bytes);
        }
        index = group_end + 1;
    }
}

/// An `IPv4address` inside an IPv6 literal: exactly four dotted decimal parts, each at most 255.
/// (The URL layer's host check accepts shorter forms; an IPv6 literal does not.)
fn ipv4_literal(spec: &[char]) -> Option<()> {
    if spec.is_empty() || spec.len() > 15 {
        return None;
    }
    let mut octets = 0;
    let mut value: u64 = 0;
    let mut octet_started = false;
    for &c in spec {
        if c == '.' {
            if !octet_started || value > 255 || octets == 3 {
                return None;
            }
            octets += 1;
            value = 0;
            octet_started = false;
        } else {
            if !is_digit(c) {
                return None;
            }
            value = value * 10 + u64::from(c as u8 - b'0');
            octet_started = true;
        }
    }
    if !octet_started || octets != 3 || value > 255 {
        return None;
    }
    Some(())
}

/// `IPv6address [ "%" scope_id ]`, as the URL layer's host check reads a literal: the address
/// must be valid and the scope id, when the `%` is there, must not be empty.
fn is_ipv6_literal(spec: &[char]) -> bool {
    if spec.len() < 2 {
        return false;
    }
    let percent = position(spec, 0, spec.len(), |c| c == '%');
    if percent == Some(spec.len() - 1) {
        return false;
    }
    let address_end = percent.unwrap_or(spec.len());
    ipv6_address(&spec[..address_end]).is_some()
}

// ---- java.net.URL ----

#[derive(Clone, Copy)]
enum Handler {
    /// `URLStreamHandler.parseURL` as it is: `ftp`, `http`, `https`, `jmod`, `jrt`.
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

/// `new URL(null, spec, null)`: whether the constructor (and so `URL.of`, given a `uri.toString()`
/// that equals the input) succeeds. Only the checks that can throw are kept; the URL's fields are
/// never read.
fn url_accepts(spec: &[char]) -> bool {
    let n = spec.len();
    // `URL` drops characters up to ' ' from both ends.
    let mut limit = n;
    while limit > 0 && spec[limit - 1] <= ' ' {
        limit -= 1;
    }
    let mut start = 0;
    while start < limit && spec[start] <= ' ' {
        start += 1;
    }
    if region_matches_ignore_case(spec, start, "url:") {
        start += 4;
    }
    let mut protocol = None;
    // A leading `#` is a reference relative to the context URL, so no protocol is read.
    if !(start < n && spec[start] == '#') {
        let mut i = start;
        while i < limit && spec[i] != '/' {
            if spec[i] == ':' {
                let name = spec[start..i].iter().collect::<String>().to_lowercase();
                if valid_protocol(&name) {
                    protocol = Some(name);
                    start = i + 1;
                }
                break;
            }
            i += 1;
        }
    }
    let Some(protocol) = protocol else {
        return false;
    };
    // `ref = spec.substring(i + 1, limit)` throws when the '#' is past the trimmed end, which the
    // constructor turns into a `MalformedURLException`.
    if let Some(hash) = position(spec, start, n, |c| c == '#') {
        if hash + 1 > limit {
            return false;
        }
        limit = hash;
    }
    let Some(handler) = handler_for(&protocol) else {
        return false;
    };
    match handler {
        Handler::Default => default_handler(spec, start, limit),
        Handler::File => {
            // The `file` handler rewrites the platform separator; on Unix that is a no-op.
            if cfg!(windows) {
                let spec: Vec<char> = spec
                    .iter()
                    .map(|&c| if c == '\\' { '/' } else { c })
                    .collect();
                default_handler(&spec, start, limit)
            } else {
                default_handler(spec, start, limit)
            }
        }
        Handler::Jar => jar_handler(spec, start, limit),
        Handler::Mailto => mailto_handler(spec, start, limit),
    }
}

/// `URL.isValidProtocol` on the lowercased protocol.
fn valid_protocol(protocol: &str) -> bool {
    let mut chars = protocol.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !java_is_letter(first) {
        return false;
    }
    chars.all(|c| java_is_letter_or_digit(c) || matches!(c, '.' | '+' | '-'))
}

/// `URLStreamHandler.parseURL` without a context URL, plus the early checks `setURL` runs for the
/// built-in handlers.
fn default_handler(spec: &[char], start: usize, limit: usize) -> bool {
    let mut end = limit;
    // The query is cut off first, so the authority and path scans stop there.
    if start < limit
        && let Some(question) = position(spec, 0, limit, |c| c == '?')
    {
        end = question;
    }
    let is_unc_name = start + 4 <= end && spec[start..start + 4].iter().all(|&c| c == '/');
    if !is_unc_name && start + 2 <= end && spec[start] == '/' && spec[start + 1] == '/' {
        let authority_start = start + 2;
        let authority_end = position_or_end(spec, authority_start, end, |c| c == '/');
        let authority = &spec[authority_start..authority_end];
        let at = position(authority, 0, authority.len(), |c| c == '@');
        let last_at = (0..authority.len()).rev().find(|&i| authority[i] == '@');
        let (user_info, host) = match at {
            None => (None, authority),
            Some(at) if Some(at) == last_at => (Some(&authority[..at]), &authority[at + 1..]),
            // More than one `@`: the authority is not server-based, and the JVM keeps an empty
            // host (so the authority check below is what decides it).
            Some(_) => (None, &[][..]),
        };
        let (host, port) = match split_port(host) {
            Some(parts) => parts,
            None => return false,
        };
        if port < -1 {
            return false;
        }
        if !host_ok(host) {
            return false;
        }
        if let Some(user_info) = user_info
            && user_info.iter().any(|&c| illegal_in_user_info(c))
        {
            return false;
        }
        if authority.iter().any(|&c| illegal_in_authority(c)) {
            return false;
        }
    }
    true
}

/// The host and port of a server-based authority, or `None` where the JVM rejects the authority.
fn split_port(host: &[char]) -> Option<(&[char], i32)> {
    if host.first() == Some(&'[') {
        let close = position(host, 0, host.len(), |c| c == ']')?;
        // An IP-literal is `[` .. `]`, which could not leave room for a single-character host.
        if close <= 2 {
            return None;
        }
        if !is_ipv6_literal(&host[1..close]) {
            return None;
        }
        let mut port = -1;
        if host.len() > close + 1 {
            if host[close + 1] != ':' {
                return None;
            }
            if host.len() > close + 2 {
                port = port_number(&host[close + 2..])?;
            }
        }
        return Some((&host[..close + 1], port));
    }
    match position(host, 0, host.len(), |c| c == ':') {
        None => Some((host, -1)),
        Some(colon) => {
            let port = if host.len() > colon + 1 {
                port_number(&host[colon + 1..])?
            } else {
                -1
            };
            Some((&host[..colon], port))
        }
    }
}

/// `Integer.parseInt(begin, end, 10)`: an optional sign, then decimal digits as Java's
/// `Character.digit` reads them, in the range of an `int`.
fn port_number(digits: &[char]) -> Option<i32> {
    let (negative, digits) = match digits.first() {
        Some('-') => (true, &digits[1..]),
        Some('+') => (false, &digits[1..]),
        _ => (false, digits),
    };
    if digits.is_empty() {
        return None;
    }
    let mut value: i64 = 0;
    for &c in digits {
        value = value * 10 + i64::from(java_decimal_digit(c)?);
        if value > i64::from(i32::MAX) + 1 {
            return None;
        }
    }
    i32::try_from(if negative { -value } else { value }).ok()
}

/// The characters the JVM's host check rejects, plus the table of Unicode characters that look
/// like URL delimiters (the fullwidth and small forms of `#`, `/`, `:`, `?`, `@`, and the like).
fn illegal_in_host(c: char) -> bool {
    let code = c as u32;
    code <= 0x1F
        || matches!(
            c,
            ' ' | '"' | '/' | '<' | '>' | '[' | '\\' | ']' | '^' | '`' | '{' | '|' | '}' | '\u{7F}'
        )
        || is_host_look_alike(c)
}

/// The delimiters an authority is split on, and the backslash, may not appear in it.
fn illegal_in_authority(c: char) -> bool {
    (c as u32) <= 0x1F || matches!(c, '?' | '/' | '#' | '\\' | '\u{7F}')
}

/// Colon is the only delimiter allowed inside user info.
fn illegal_in_user_info(c: char) -> bool {
    (c as u32) <= 0x1F || matches!(c, '?' | '/' | '#' | '@' | '[' | '\\' | ']' | '\u{7F}')
}

/// The scope id of an IPv6 literal may not carry a delimiter.
fn illegal_in_scope(c: char) -> bool {
    (c as u32) <= 0x1F || matches!(c, '?' | '/' | '#' | '[' | ']' | '\\' | '\u{7F}')
}

/// Characters Unicode shapes like a URL delimiter, which the JVM refuses in a host so that an
/// authority cannot be spoofed. Found by asking the JVM about every BMP character in a host.
fn is_host_look_alike(c: char) -> bool {
    matches!(
        c,
        '\u{2047}'
            | '\u{2048}'
            | '\u{2049}'
            | '\u{2100}'
            | '\u{2101}'
            | '\u{2105}'
            | '\u{2106}'
            | '\u{2A74}'
            | '\u{FE55}'
            | '\u{FE56}'
            | '\u{FE5F}'
            | '\u{FE6B}'
            | '\u{FF03}'
            | '\u{FF0F}'
            | '\u{FF1A}'
            | '\u{FF1F}'
            | '\u{FF20}'
    )
}

/// The URL layer's host check.
fn host_ok(host: &[char]) -> bool {
    if host.len() >= 2 && host[0] == '[' && host[host.len() - 1] == ']' {
        let inner = &host[1..host.len() - 1];
        if !is_ipv6_literal(inner) {
            return false;
        }
        if let Some(percent) = position(inner, 0, inner.len(), |c| c == '%')
            && inner[percent..].iter().any(|&c| illegal_in_scope(c))
        {
            return false;
        }
        return true;
    }
    !host.iter().any(|&c| illegal_in_host(c))
}

/// The `jar` handler: only `jar:...!/...` whose inner URL builds, or a bare `#ref`.
fn jar_handler(spec: &[char], start: usize, limit: usize) -> bool {
    let ref_only = position(spec, limit, spec.len(), |c| c == '#') == Some(start);
    // `absoluteSpec` looks at the untrimmed spec.
    let absolute = region_matches_ignore_case(spec, 0, "jar:");
    let inner = &spec[start..limit];
    if region_matches_ignore_case(inner, 0, "jar:") {
        // Nested jar URLs are refused.
        return false;
    }
    if absolute {
        let Some(bang) = last_bang_slash(inner) else {
            return false;
        };
        return url_accepts(&inner[..bang]);
    }
    // Without a context URL the relative form has no file to resolve against.
    ref_only
}

/// Just past the last `!/`.
fn last_bang_slash(spec: &[char]) -> Option<usize> {
    (0..spec.len().saturating_sub(1))
        .rev()
        .find(|&i| spec[i] == '!' && spec[i + 1] == '/')
}

/// The `mailto` handler: an address that is not blank, then a host that is empty by construction.
fn mailto_handler(spec: &[char], start: usize, limit: usize) -> bool {
    let address = &spec[start.min(limit)..limit];
    !address.iter().all(|&c| java_is_whitespace(c))
}

#[cfg(test)]
mod tests {
    use super::is_valid_url;

    /// `URL.of` re-parses the spec after a `url:` prefix as a URI before building the URL, so a
    /// spec whose remainder is not a URI is rejected even though the URL constructor accepts it.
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
    }

    /// A character that merely looks like a URL delimiter is not one, and the host check refuses
    /// the look-alikes so an authority cannot be spoofed; other non-ASCII characters are fine.
    /// Every value here is checked against JBR 25.0.4.1.
    #[test]
    fn look_alike_delimiters_are_refused_in_a_host() {
        assert!(!is_valid_url("http://example\u{FF0F}com/"));
        assert!(!is_valid_url("http://a\u{FF1A}b/"));
        assert!(!is_valid_url("http://a\u{2047}b/"));
        assert!(!is_valid_url("http://a\u{FE55}b/"));
        assert!(is_valid_url("http://\u{4F8B}\u{5B50}.\u{6D4B}\u{8BD5}/"));
    }

    /// IP-literals: `::` alone, a full eight groups, and an IPv4 address as the last two groups.
    /// Every value here is checked against JBR 25.0.4.1.
    #[test]
    fn ip_literals() {
        assert!(is_valid_url("http://[::]/"));
        assert!(is_valid_url("http://[1:2:3:4:5:6:7:8]/"));
        assert!(is_valid_url("http://[::1.2.3.4]/"));
        assert!(is_valid_url("http://[1:2:3:4:5:6:1.2.3.4]/"));
        assert!(is_valid_url("http://[::1%25en0]/"));
        assert!(!is_valid_url("http://[1:2:3:4:5:6:7:8:9]/"));
        assert!(!is_valid_url("http://[::ffff:1.23.4]/"));
    }
}
