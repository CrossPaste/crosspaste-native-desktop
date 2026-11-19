//! Launch-at-login service, ported from Kotlin `DesktopAppStartUpService` / `MacAppStartUpService`.
//!
//! Only interactive GUI sessions invoke this service (Kotlin guards `followConfig()` behind
//! `!headless`), and non-production (`debug_assertions`) builds are a no-op so development
//! never modifies the user's real `~/Library/LaunchAgents` entry.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::paths;
use crate::persist::OneFilePersist;

/// macOS bundle identifier used by Kotlin (`-Dmac.bundleID=com.crosspaste.mac`).
/// The packaged macOS app's `CFBundleIdentifier` must match this value (or read it from
/// `NSBundle.mainBundle.bundleIdentifier` once app bundling lands).
pub const MACOS_BUNDLE_ID: &str = "com.crosspaste.mac";
const LAUNCH_AGENTS_REL_DIR: &str = "Library/LaunchAgents";
const MINIMIZE_ARG: &str = "--minimize";

/// macOS LaunchAgent manager (`~/Library/LaunchAgents/<bundleID>.plist`).
pub struct MacAppStartUpService {
    plist_path: PathBuf,
    bundle_id: String,
    executable_path: PathBuf,
}

impl MacAppStartUpService {
    pub fn new(
        home_dir: &Path,
        bundle_id: impl Into<String>,
        executable_path: impl Into<PathBuf>,
    ) -> Self {
        let bundle_id = bundle_id.into();
        let plist_path = home_dir
            .join(LAUNCH_AGENTS_REL_DIR)
            .join(format!("{bundle_id}.plist"));
        Self {
            plist_path,
            bundle_id,
            executable_path: executable_path.into(),
        }
    }

    pub fn for_current_app() -> io::Result<Self> {
        let home_dir = paths::home_dir()?;
        let executable_path = std::env::current_exe()?;
        Ok(Self::new(&home_dir, MACOS_BUNDLE_ID, executable_path))
    }

    #[cfg(test)]
    pub fn plist_path(&self) -> &Path {
        &self.plist_path
    }

    pub fn follow_config(&self, enable_auto_start_up: bool) {
        if enable_auto_start_up {
            self.make_auto_start_up();
        } else {
            self.remove_auto_start_up();
        }
    }

    pub fn is_auto_start_up(&self) -> bool {
        self.plist_path.exists()
    }

    pub fn make_auto_start_up(&self) {
        if self.is_auto_start_up() {
            return;
        }
        tracing::info!(path = %self.plist_path.display(), "Make auto startup");
        let content = render_launch_agent_plist(&self.bundle_id, &self.executable_path);
        if let Err(error) =
            OneFilePersist::new(self.plist_path.clone()).save_bytes(content.as_bytes())
        {
            tracing::error!(
                path = %self.plist_path.display(),
                %error,
                "Failed to make auto startup"
            );
        }
    }

    pub fn remove_auto_start_up(&self) {
        if !self.is_auto_start_up() {
            return;
        }
        tracing::info!(path = %self.plist_path.display(), "Remove auto startup");
        match fs::remove_file(&self.plist_path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::error!(
                    path = %self.plist_path.display(),
                    %error,
                    "Failed to remove auto startup"
                );
            }
        }
    }
}

/// Cross-platform wrapper matching Kotlin `DesktopAppStartUpService`.
///
/// Operations are gated by `is_production` (`!cfg!(debug_assertions)`) so debug builds never
/// touch OS login items. Windows and Linux backends come with their platform layers.
pub struct DesktopAppStartUpService {
    is_production: bool,
    macos: Option<MacAppStartUpService>,
}

impl DesktopAppStartUpService {
    pub fn for_current_app() -> io::Result<Self> {
        if cfg!(debug_assertions) {
            return Ok(Self {
                is_production: false,
                macos: None,
            });
        }
        let macos = if cfg!(target_os = "macos") {
            Some(MacAppStartUpService::for_current_app()?)
        } else {
            None
        };
        Ok(Self {
            is_production: true,
            macos,
        })
    }

    #[cfg(test)]
    fn with_macos(is_production: bool, macos: MacAppStartUpService) -> Self {
        Self {
            is_production,
            macos: Some(macos),
        }
    }

    pub fn follow_config(&self, enable_auto_start_up: bool) {
        if !self.is_production {
            return;
        }
        if let Some(macos) = &self.macos {
            macos.follow_config(enable_auto_start_up);
        }
    }

    #[allow(dead_code)] // Used by the Settings UI launch-at-login toggle once wired.
    pub fn is_auto_start_up(&self) -> bool {
        if !self.is_production {
            return false;
        }
        self.macos
            .as_ref()
            .is_some_and(MacAppStartUpService::is_auto_start_up)
    }

    #[allow(dead_code)] // Used by the Settings UI launch-at-login toggle once wired.
    pub fn make_auto_start_up(&self) {
        if !self.is_production {
            return;
        }
        if let Some(macos) = &self.macos {
            macos.make_auto_start_up();
        }
    }

    #[allow(dead_code)] // Used by the Settings UI launch-at-login toggle once wired.
    pub fn remove_auto_start_up(&self) {
        if !self.is_production {
            return;
        }
        if let Some(macos) = &self.macos {
            macos.remove_auto_start_up();
        }
    }
}

fn render_launch_agent_plist(bundle_id: &str, executable_path: &Path) -> String {
    let label = escape_xml(bundle_id);
    let exe = escape_xml(&executable_path.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{label}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe}</string>
        <string>{MINIMIZE_ARG}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>"#
    )
}

fn escape_xml(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Matches Kotlin `MacAppStartUpService.makeAutoStartUp` (`DesktopAppStartUpService.kt:95-113`).
    #[test]
    fn plist_matches_kotlin_format() {
        let home = tempfile::tempdir().unwrap();
        let exe = Path::new("/Applications/CrossPaste.app/Contents/MacOS/CrossPaste");
        let service = MacAppStartUpService::new(home.path(), MACOS_BUNDLE_ID, exe);

        assert!(!service.is_auto_start_up());
        service.make_auto_start_up();
        assert!(service.is_auto_start_up());

        let expected = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.crosspaste.mac</string>
    <key>ProgramArguments</key>
    <array>
        <string>/Applications/CrossPaste.app/Contents/MacOS/CrossPaste</string>
        <string>--minimize</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>"#;
        assert_eq!(
            service.plist_path(),
            home.path()
                .join("Library/LaunchAgents/com.crosspaste.mac.plist")
        );
        assert_eq!(fs::read_to_string(service.plist_path()).unwrap(), expected);
    }

    #[test]
    fn make_does_not_overwrite_existing_plist() {
        let home = tempfile::tempdir().unwrap();
        let service = MacAppStartUpService::new(
            home.path(),
            MACOS_BUNDLE_ID,
            "/Applications/CrossPaste.app/Contents/MacOS/CrossPaste",
        );
        fs::create_dir_all(service.plist_path().parent().unwrap()).unwrap();
        fs::write(service.plist_path(), "custom").unwrap();

        service.make_auto_start_up();

        assert_eq!(fs::read_to_string(service.plist_path()).unwrap(), "custom");
    }

    #[test]
    fn follow_config_enables_and_disables_launch_agent() {
        let home = tempfile::tempdir().unwrap();
        let service = MacAppStartUpService::new(
            home.path(),
            MACOS_BUNDLE_ID,
            "/Applications/CrossPaste.app/Contents/MacOS/CrossPaste",
        );

        service.follow_config(true);
        assert!(service.is_auto_start_up());

        service.follow_config(false);
        assert!(!service.is_auto_start_up());

        // Removing again when already absent is a no-op.
        service.remove_auto_start_up();
        assert!(!service.is_auto_start_up());
    }

    #[test]
    fn xml_escapes_special_characters_in_executable_path() {
        let home = tempfile::tempdir().unwrap();
        let service = MacAppStartUpService::new(
            home.path(),
            MACOS_BUNDLE_ID,
            "/Users/A&B/<Apps>/CrossPaste.app/Contents/MacOS/CrossPaste",
        );

        service.make_auto_start_up();
        let expected = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.crosspaste.mac</string>
    <key>ProgramArguments</key>
    <array>
        <string>/Users/A&amp;B/&lt;Apps&gt;/CrossPaste.app/Contents/MacOS/CrossPaste</string>
        <string>--minimize</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>"#;
        assert_eq!(fs::read_to_string(service.plist_path()).unwrap(), expected);
    }

    #[test]
    fn production_service_delegates_to_backend() {
        let home = tempfile::tempdir().unwrap();
        let macos = MacAppStartUpService::new(
            home.path(),
            MACOS_BUNDLE_ID,
            "/Applications/CrossPaste.app/Contents/MacOS/CrossPaste",
        );
        let plist_path = macos.plist_path().to_path_buf();
        let prod = DesktopAppStartUpService::with_macos(true, macos);

        assert!(!prod.is_auto_start_up());
        prod.follow_config(true);
        assert!(prod.is_auto_start_up());
        assert!(plist_path.exists());

        prod.follow_config(false);
        assert!(!prod.is_auto_start_up());
        assert!(!plist_path.exists());
    }

    #[test]
    fn non_production_service_is_a_noop() {
        let home = tempfile::tempdir().unwrap();
        let macos = MacAppStartUpService::new(
            home.path(),
            MACOS_BUNDLE_ID,
            "/Applications/CrossPaste.app/Contents/MacOS/CrossPaste",
        );
        let plist_path = macos.plist_path().to_path_buf();
        let dev = DesktopAppStartUpService::with_macos(false, macos);

        dev.follow_config(true);
        dev.make_auto_start_up();
        assert!(!dev.is_auto_start_up());
        assert!(!plist_path.exists());

        fs::create_dir_all(plist_path.parent().unwrap()).unwrap();
        fs::write(&plist_path, "existing").unwrap();
        dev.remove_auto_start_up();
        assert!(!dev.is_auto_start_up());
        assert_eq!(fs::read_to_string(&plist_path).unwrap(), "existing");
    }
}
