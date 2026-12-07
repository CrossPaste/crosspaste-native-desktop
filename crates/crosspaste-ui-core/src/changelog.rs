//! Product-facing changelog loader and version badge evaluation.
//!
//! Mirrors Kotlin `com.crosspaste.app.ChangelogService` and `MainMenuView.kt` badge logic:
//! - Bundles `whats-new/en.md` and `whats-new/zh.md`.
//! - Parses `# [version] - date` sections and trims leading/trailing blank body lines.
//! - Compares semver strings for the sidebar unread changelog dot.

const WHATS_NEW_EN: &str = include_str!("../whats-new/en.md");
const WHATS_NEW_ZH: &str = include_str!("../whats-new/zh.md");

/// A single product-facing release note section parsed from `whats-new/{language}.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangelogEntry {
    pub version: String,
    pub date: String,
    pub body: Vec<String>,
}

/// Loads bundled product changelog entries for `locale` (`zh*` -> Chinese, else English).
pub fn load_changelog_entries(locale: &str) -> Vec<ChangelogEntry> {
    let text = if locale.trim().to_ascii_lowercase().starts_with("zh") {
        WHATS_NEW_ZH
    } else {
        WHATS_NEW_EN
    };
    parse_changelog(text)
}

/// Parses `# [version] - date` markdown sections matching Kotlin `ChangelogService.parse`.
pub fn parse_changelog(text: &str) -> Vec<ChangelogEntry> {
    let mut entries = Vec::new();
    let mut current_version: Option<String> = None;
    let mut current_date = String::new();
    let mut current_body: Vec<String> = Vec::new();

    let flush = |entries: &mut Vec<ChangelogEntry>,
                 version: &mut Option<String>,
                 date: &mut String,
                 body: &mut Vec<String>| {
        if let Some(ver) = version.take() {
            entries.push(ChangelogEntry {
                version: ver,
                date: std::mem::take(date),
                body: trim_blank_edges(std::mem::take(body)),
            });
        }
    };

    for line in text.lines() {
        if let Some((ver, date)) = parse_version_header(line.trim()) {
            flush(
                &mut entries,
                &mut current_version,
                &mut current_date,
                &mut current_body,
            );
            current_version = Some(ver);
            current_date = date;
        } else if current_version.is_some() {
            current_body.push(line.to_owned());
        }
    }
    flush(
        &mut entries,
        &mut current_version,
        &mut current_date,
        &mut current_body,
    );
    entries
}

fn parse_version_header(trimmed: &str) -> Option<(String, String)> {
    let rest = trimmed.strip_prefix('#')?.trim_start();
    let rest = rest.strip_prefix('[')?;
    let close_idx = rest.find(']')?;
    let version = rest[..close_idx].trim();
    if version.is_empty() {
        return None;
    }
    let after_bracket = rest[close_idx + 1..].trim_start();
    let date = after_bracket.strip_prefix('-')?.trim();
    if date.is_empty() {
        return None;
    }
    Some((version.to_owned(), date.to_owned()))
}

fn trim_blank_edges(lines: Vec<String>) -> Vec<String> {
    let start = lines.iter().position(|line| !line.trim().is_empty());
    let Some(start) = start else {
        return Vec::new();
    };
    let end = lines
        .iter()
        .rposition(|line| !line.trim().is_empty())
        .unwrap_or(start);
    lines[start..=end].to_vec()
}

/// Parsed semantic version `(major, minor, patch, pre_release)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSemver {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre_release: Option<String>,
}

/// Parses a `major.minor.patch[-pre][+build]` string (accepting an optional leading `v`/`V`).
pub fn parse_semver(raw: &str) -> Option<ParsedSemver> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() {
        return None;
    }
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, pre) = match without_build.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p.to_owned())),
        Some((c, _)) => (c, None),
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(ParsedSemver {
        major,
        minor,
        patch,
        pre_release: pre,
    })
}

impl Ord for ParsedSemver {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre_release, &other.pre_release) {
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for ParsedSemver {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    let mut a_parts = a.split('.');
    let mut b_parts = b.split('.');
    loop {
        match (a_parts.next(), b_parts.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(ap), Some(bp)) => {
                let ord = match (ap.parse::<u64>(), bp.parse::<u64>()) {
                    (Ok(an), Ok(bn)) => an.cmp(&bn),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => ap.cmp(bp),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

/// Returns `true` when `candidate` is strictly newer than `current` per semver ordering.
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    match (parse_semver(candidate), parse_semver(current)) {
        (Some(cand), Some(curr)) => cand > curr,
        _ => false,
    }
}

/// Returns `true` when the unread changelog badge should be shown in the sidebar,
/// matching Kotlin `MainMenuView.kt`: `lastSeenChangelogVersion` is non-blank and `< currentVersion`.
pub fn should_show_changelog_badge(last_seen: &str, current_version: &str) -> bool {
    if last_seen.trim().is_empty() {
        return false;
    }
    is_newer_version(current_version, last_seen)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_en_and_zh_changelogs_parse_cleanly() {
        let en = load_changelog_entries("en");
        let zh = load_changelog_entries("zh");
        let zh_hant = load_changelog_entries("zh-Hant");
        assert!(!en.is_empty());
        assert!(!zh.is_empty());
        assert_eq!(zh, zh_hant);
        assert_eq!(en[0].version, "3.0.0");
        assert_eq!(zh[0].version, "3.0.0");
        assert_eq!(en[1].version, "2.3.2");
        assert_eq!(zh[1].version, "2.3.2");
        assert!(!en[0].body.is_empty());
    }

    #[test]
    fn parse_changelog_trims_blank_edges_and_ignores_preamble() {
        let sample = "\
Preamble text ignored

# [2.3.1] - 2026-10-28

## Search
Fixed issue.

# [2.3.0] - 2026-10-23

- Item one
- Item two

";
        let entries = parse_changelog(sample);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].version, "2.3.1");
        assert_eq!(entries[0].date, "2026-10-28");
        assert_eq!(entries[0].body, vec!["## Search", "Fixed issue."]);
        assert_eq!(entries[1].version, "2.3.0");
        assert_eq!(entries[1].body, vec!["- Item one", "- Item two"]);
    }

    #[test]
    fn semver_and_changelog_badge_match_kotlin_rules() {
        assert!(!should_show_changelog_badge("", "3.0.0"));
        assert!(!should_show_changelog_badge("3.0.0", "3.0.0"));
        assert!(!should_show_changelog_badge("3.1.0", "3.0.0"));
        assert!(should_show_changelog_badge("0.0.0", "3.0.0"));
        assert!(should_show_changelog_badge("2.3.1", "3.0.0"));
        assert!(is_newer_version("3.0.0", "3.0.0-beta.1"));
        assert!(is_newer_version("3.0.0-beta.2", "3.0.0-beta.1"));
    }
}
