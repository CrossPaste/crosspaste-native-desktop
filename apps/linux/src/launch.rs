//! Command-line launch flags and post-exit relaunch helpers for the Linux GTK4 shell.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Parsed CLI options for `crosspaste-linux`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LaunchOptions {
    /// Start the service host without immediately presenting the history window.
    pub start_minimized: bool,
    /// Print the detected Linux session capabilities to stdout and exit without opening GTK.
    pub probe_session: bool,
    /// Print CLI usage information and exit.
    pub show_help: bool,
}

impl LaunchOptions {
    pub fn parse<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut options = Self::default();
        for arg in args {
            match arg.as_ref().to_ascii_lowercase().as_str() {
                "--minimize" => options.start_minimized = true,
                "--probe-session" => options.probe_session = true,
                "-h" | "--help" => options.show_help = true,
                _ => {}
            }
        }
        options
    }

    pub fn usage() -> &'static str {
        "Usage: crosspaste-linux [OPTIONS]\n\
         \n\
         Options:\n\
         \x20 --minimize        Start the service host without opening the history window\n\
         \x20 --probe-session   Print detected Linux session capabilities and exit\n\
         \x20 -h, --help        Show this help message"
    }
}

/// Resolves an optional packaged `start.sh` helper next to `executable` (matching Kotlin's
/// `/usr/lib/crosspaste/bin/start.sh` layout).
pub fn find_packaged_start_script(executable: &Path) -> Option<PathBuf> {
    let exe_dir = executable.parent()?;
    [
        exe_dir.join("start.sh"),
        exe_dir.join("bin").join("start.sh"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

/// Resolved post-exit relaunch target and optional AppImage extract-and-run flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchTarget {
    pub executable: PathBuf,
    pub is_appimage: bool,
    pub appimage_extract_and_run: bool,
}

fn is_appimage_extract_and_run(appdir: &Path, extract_env: Option<&std::ffi::OsStr>) -> bool {
    if let Some(raw) = extract_env.and_then(|v| v.to_str()) {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && trimmed != "0"
            && !trimmed.eq_ignore_ascii_case("false")
            && !trimmed.eq_ignore_ascii_case("no")
        {
            return true;
        }
    }
    appdir
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("appimage_extracted_"))
}

/// Resolves the persistent executable path for post-exit relaunch, preferring the validated outer
/// `$APPIMAGE` file when running inside an AppImage (`$APPDIR` contains `current_exe`) so the
/// relaunch does not reference an ephemeral mount/extraction directory.
pub fn resolve_relaunch_executable(
    current_exe: &Path,
    appimage: Option<&std::ffi::OsStr>,
    appdir: Option<&std::ffi::OsStr>,
    extract_env: Option<&std::ffi::OsStr>,
) -> RelaunchTarget {
    if let (Some(appimage_os), Some(appdir_os)) = (appimage, appdir)
        && !appimage_os.is_empty()
        && !appdir_os.is_empty()
    {
        let appimage_path = PathBuf::from(appimage_os);
        let appdir_path = PathBuf::from(appdir_os);
        if appimage_path.is_absolute()
            && appimage_path.is_file()
            && appdir_path.is_absolute()
            && appdir_path.is_dir()
        {
            let exe_cmp =
                std::fs::canonicalize(current_exe).unwrap_or_else(|_| current_exe.to_path_buf());
            let dir_cmp =
                std::fs::canonicalize(&appdir_path).unwrap_or_else(|_| appdir_path.clone());
            if exe_cmp.starts_with(&dir_cmp) {
                let extract_and_run = is_appimage_extract_and_run(&appdir_path, extract_env);
                return RelaunchTarget {
                    executable: appimage_path,
                    is_appimage: true,
                    appimage_extract_and_run: extract_and_run,
                };
            }
        }
    }
    RelaunchTarget {
        executable: current_exe.to_path_buf(),
        is_appimage: false,
        appimage_extract_and_run: false,
    }
}

/// Spawns a detached helper process that waits for `current_pid` to exit (releasing `app.lock`)
/// and then relaunches `executable` (matching Kotlin `linux_start.sh <pid>`).
///
/// Passes `current_pid` and `executable` strictly as positional arguments (`$1` / `$2`) — never
/// interpolated into a shell command string — and bounds the wait to 15 seconds so a stuck exit
/// never leaks a perpetual background shell.
pub fn spawn_relaunch_after_exit(current_pid: u32, executable: &Path) -> io::Result<()> {
    spawn_relaunch_after_exit_with_mode(current_pid, executable, false, false)
}

fn spawn_relaunch_after_exit_with_mode(
    current_pid: u32,
    executable: &Path,
    skip_packaged_start_script: bool,
    appimage_extract_and_run: bool,
) -> io::Result<()> {
    let start_script = if skip_packaged_start_script {
        None
    } else {
        find_packaged_start_script(executable)
    };
    let mut cmd = if let Some(start_script) = start_script {
        let mut c = Command::new("/bin/sh");
        c.arg(start_script).arg(current_pid.to_string());
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.arg("-c")
            .arg(
                "pid=\"$1\"; exe=\"$2\"; shift 2; i=0; \
                 while kill -0 \"$pid\" 2>/dev/null && [ \"$i\" -lt 75 ]; do \
                   sleep 0.2; i=$((i + 1)); \
                 done; \
                 if ! kill -0 \"$pid\" 2>/dev/null; then exec \"$exe\" \"$@\"; fi",
            )
            .arg("--")
            .arg(current_pid.to_string())
            .arg(executable.as_os_str());
        if appimage_extract_and_run {
            c.arg("--appimage-extract-and-run");
        }
        c
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn().map(|_| ())
}

/// Convenience wrapper that schedules a relaunch of `std::env::current_exe()` (or validated outer
/// `$APPIMAGE`) after this process exits (used after storage migration completes and shuts down
/// `AppHost`).
pub fn relaunch_current_executable_after_exit() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let target = resolve_relaunch_executable(
        &exe,
        std::env::var_os("APPIMAGE").as_deref(),
        std::env::var_os("APPDIR").as_deref(),
        std::env::var_os("APPIMAGE_EXTRACT_AND_RUN").as_deref(),
    );
    spawn_relaunch_after_exit_with_mode(
        std::process::id(),
        &target.executable,
        target.is_appimage,
        target.appimage_extract_and_run,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_packaged_start_script_next_to_executable() {
        let dir =
            std::env::temp_dir().join(format!("crosspaste-launch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin_dir = dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join("crosspaste-linux");
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(find_packaged_start_script(&exe), None);

        let start_sh = bin_dir.join("start.sh");
        std::fs::write(&start_sh, b"#!/bin/sh\n").unwrap();
        assert_eq!(find_packaged_start_script(&exe), Some(start_sh));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_known_flags_case_insensitively() {
        let opts = LaunchOptions::parse(["crosspaste-linux", "--MINIMIZE", "--probe-session"]);
        assert!(opts.start_minimized);
        assert!(opts.probe_session);
        assert!(!opts.show_help);
    }

    #[test]
    fn defaults_to_false_and_ignores_unknown_flags() {
        let opts = LaunchOptions::parse(["crosspaste-linux", "--unknown"]);
        assert_eq!(opts, LaunchOptions::default());
    }

    #[test]
    fn parses_help_short_and_long() {
        assert!(LaunchOptions::parse(["crosspaste-linux", "-h"]).show_help);
        assert!(LaunchOptions::parse(["crosspaste-linux", "--help"]).show_help);
    }

    #[test]
    fn resolve_relaunch_executable_prefers_validated_appimage() {
        let dir = std::env::temp_dir().join(format!(
            "crosspaste-launch-appimage-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let appdir = dir.join("appimage_extracted_abc");
        let inner = appdir.join("usr/bin/crosspaste-linux");
        std::fs::create_dir_all(inner.parent().unwrap()).unwrap();
        std::fs::write(&inner, b"").unwrap();
        let outer = dir.join("CrossPaste.AppImage");
        std::fs::write(&outer, b"").unwrap();

        assert_eq!(
            resolve_relaunch_executable(
                &inner,
                Some(outer.as_os_str()),
                Some(appdir.as_os_str()),
                None
            ),
            RelaunchTarget {
                executable: outer.clone(),
                is_appimage: true,
                appimage_extract_and_run: true,
            }
        );
        assert_eq!(
            resolve_relaunch_executable(&inner, None, Some(appdir.as_os_str()), None),
            RelaunchTarget {
                executable: inner.clone(),
                is_appimage: false,
                appimage_extract_and_run: false,
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
