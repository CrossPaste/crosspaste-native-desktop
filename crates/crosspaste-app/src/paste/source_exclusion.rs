//! Port of Kotlin `DesktopSourceExclusionService` (the read side): applications whose clipboard
//! content is never recorded, by exact name or by a case-insensitive substring. Editing the
//! lists comes with config writes.

use tracing::warn;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopSourceExclusionService {
    exclusions: Vec<String>,
    patterns: Vec<String>,
}

impl DesktopSourceExclusionService {
    /// From the config's `sourceExclusions` and `sourceExclusionPatterns`, each a JSON array of
    /// strings inside a string. A value that does not decode excludes nothing (Kotlin throws
    /// there, which drops the capture).
    pub fn new(source_exclusions: &str, source_exclusion_patterns: &str) -> Self {
        Self {
            exclusions: decode("sourceExclusions", source_exclusions),
            patterns: decode("sourceExclusionPatterns", source_exclusion_patterns),
        }
    }

    pub fn is_excluded(&self, source: Option<&str>) -> bool {
        let Some(source) = source else {
            return false;
        };
        self.exclusions.iter().any(|e| e == source)
            || self
                .patterns
                .iter()
                .any(|pattern| contains_ignore_case(source, pattern))
    }
}

fn decode(key: &str, json: &str) -> Vec<String> {
    serde_json::from_str(json).unwrap_or_else(|e| {
        warn!("Ignoring {key}, not a JSON list of strings: {e}");
        Vec::new()
    })
}

/// Kotlin `Char.equals(other, ignoreCase = true)`, which compares the JDK's simple (one-char)
/// case mappings. Rust offers only the full mappings, so a character whose full mapping has
/// several characters is kept as is: where its simple mapping differs (`İ` lowercases to `i`,
/// the Greek letters with iota subscript uppercase to their title-case forms), a pattern may
/// miss a source Kotlin would exclude.
fn char_eq_ignore_case(a: char, b: char) -> bool {
    fn single(mut mapped: impl Iterator<Item = char>, c: char) -> char {
        match (mapped.next(), mapped.next()) {
            (Some(m), None) => m,
            _ => c,
        }
    }
    if a == b {
        return true;
    }
    let (ua, ub) = (single(a.to_uppercase(), a), single(b.to_uppercase(), b));
    ua == ub || single(ua.to_lowercase(), ua) == single(ub.to_lowercase(), ub)
}

/// Kotlin `String.contains(other, ignoreCase = true)`.
fn contains_ignore_case(text: &str, pattern: &str) -> bool {
    let text: Vec<char> = text.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    if pattern.is_empty() {
        return true;
    }
    text.windows(pattern.len()).any(|window| {
        window
            .iter()
            .zip(&pattern)
            .all(|(&a, &b)| char_eq_ignore_case(a, b))
    })
}

/// The read cases of Kotlin `DesktopSourceExclusionServiceTest` (the edit cases come with
/// config writes).
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_exclusions_match_the_whole_source_only() {
        let service = DesktopSourceExclusionService::new(r#"["Bitwarden"]"#, "[]");
        assert!(service.is_excluded(Some("Bitwarden")));
        assert!(!service.is_excluded(Some("bitwarden")));
        assert!(!service.is_excluded(Some("Bitwarden Desktop")));
        assert!(!service.is_excluded(None));
    }

    #[test]
    fn patterns_match_as_case_insensitive_substrings() {
        let service = DesktopSourceExclusionService::new("[]", r#"["bitw"]"#);
        assert!(service.is_excluded(Some("Bitwarden")));
        assert!(service.is_excluded(Some("org.BITWARDEN.desktop")));
        assert!(!service.is_excluded(Some("KeePassXC")));
    }

    #[test]
    fn an_undecodable_list_excludes_nothing() {
        let service = DesktopSourceExclusionService::new("not json", "[1]");
        assert!(!service.is_excluded(Some("Bitwarden")));
    }
}
