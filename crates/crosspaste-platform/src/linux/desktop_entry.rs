//! Minimal reader for freedesktop `.desktop` files (`[Desktop Entry]` group only),
//! ported from Kotlin `LinuxDesktopEntry.kt`.

/// Reads `key=` from the `[Desktop Entry]` group, returning `None` when absent or empty.
pub fn value(content: &str, key: &str) -> Option<String> {
    let mut in_desktop_entry = false;
    let prefix = format!("{key}=");
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.starts_with('[') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if in_desktop_entry && let Some(val) = line.strip_prefix(&prefix) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
            return None;
        }
    }
    None
}

/// Resolves the source name for a `.desktop` file (`StartupWMClass` or file stem).
pub fn source_name(content: &str, file_name: &str) -> String {
    value(content, "StartupWMClass").unwrap_or_else(|| strip_desktop_suffix(file_name).to_owned())
}

/// Reads the `Icon=` key from the `[Desktop Entry]` group.
pub fn parse_icon_name(content: &str) -> Option<String> {
    value(content, "Icon")
}

fn strip_desktop_suffix(file_name: &str) -> &str {
    if file_name.len() >= ".desktop".len()
        && file_name[file_name.len() - ".desktop".len()..].eq_ignore_ascii_case(".desktop")
    {
        &file_name[..file_name.len() - ".desktop".len()]
    } else {
        file_name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_desktop_entry_group() {
        let content = "\
[Desktop Entry]
Name=Firefox
Icon=firefox
StartupWMClass=firefox-esr

[Desktop Action new-window]
Name=New Window
Icon=window-new
";
        assert_eq!(value(content, "Icon").as_deref(), Some("firefox"));
        assert_eq!(
            source_name(content, "org.mozilla.firefox.desktop"),
            "firefox-esr"
        );
    }

    #[test]
    fn falls_back_to_file_stem_without_startup_wm_class() {
        let content = "[Desktop Entry]\nName=Terminal\n";
        assert_eq!(
            source_name(content, "org.gnome.Terminal.DESKTOP"),
            "org.gnome.Terminal"
        );
    }
}
