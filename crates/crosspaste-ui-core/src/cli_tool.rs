//! Cross-platform CLI command installation and shell availability probing.
//!
//! Mirrors Kotlin `com.crosspaste.cli.CliSymlinkService`:
//! - Resolves the bundled or dev-built `crosspaste` CLI executable.
//! - On macOS, manages the `/usr/local/bin/crosspaste` symlink with AppTranslocation and
//!   foreign-file conflict safety, attempting a direct symlink first and falling back to
//!   an `osascript` administrator-privilege prompt.
//! - Probes login shells (`/bin/zsh`, `/bin/bash`) with a bounded timeout and explicit
//!   output marker so user shell banners never confuse resolution.

use std::fs;
#[cfg(unix)]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::time::{Duration, Instant};

pub const DEFAULT_MACOS_LINK_PATH: &str = "/usr/local/bin/crosspaste";
pub const UNIX_COMMAND_NAME: &str = "crosspaste";
pub const WINDOWS_COMMAND_NAME: &str = "crosspaste-cli";
const RESOLVED_MARKER: &str = "__CROSSPASTE_RESOLVED__";
#[cfg(unix)]
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(unix)]
const MAX_PROBE_BYTES: usize = 64 * 1024;

/// Installation state matching Kotlin `CliSymlinkState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliSymlinkState {
    Probing,
    BinaryMissing,
    ExternallyManaged,
    Translocated,
    Installed,
    NotInstalled,
    NeedsRepair,
    Conflict,
}

/// Outcome of an install/repair request matching Kotlin `CliInstallResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliInstallResult {
    Success,
    Cancelled,
    Failure,
}

/// Whether the CLI command resolves in a given shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellAvailability {
    pub shell: String,
    pub resolved_path: Option<String>,
    pub available: bool,
}

/// Snapshot returned to native UI shells for the Command Line extension sub-page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliToolStatus {
    pub state: CliSymlinkState,
    pub command_name: String,
    pub binary_path: Option<String>,
    pub link_path: String,
    pub shells: Vec<ShellAvailability>,
}

/// Extracts the marker-tagged path from a shell probe's stdout, ignoring profile banners.
pub fn parse_resolved_command(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        line.strip_prefix(RESOLVED_MARKER)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    })
}

/// Maps an `osascript` exit code + stderr to [`CliInstallResult`].
/// AppleScript reports a cancelled admin prompt as error `(-128)`.
pub fn classify_osascript_result(exit_code: i32, stderr: &str) -> CliInstallResult {
    if exit_code == 0 {
        CliInstallResult::Success
    } else if stderr.contains("(-128)") {
        CliInstallResult::Cancelled
    } else {
        CliInstallResult::Failure
    }
}

/// Resolves the CLI executable path for the current app installation or dev build.
pub fn resolve_default_cli_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("CROSSPASTE_CLI_BINARY") {
        let path = PathBuf::from(explicit.trim());
        if path.is_file() {
            return Some(path);
        }
    }

    let current_exe = std::env::current_exe().ok();
    resolve_cli_binary_from_exe(current_exe.as_deref())
}

/// Returns `true` when `a` and `b` refer to the exact same underlying file on disk.
///
/// On case-insensitive macOS APFS/HFS+ volumes, `Contents/MacOS/crosspaste` and
/// `Contents/MacOS/CrossPaste` compare unequal as path strings while sharing the same
/// `(dev, ino)` — comparing file identity prevents treating the GUI binary as the CLI.
fn is_same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) {
            return ma.dev() == mb.dev() && ma.ino() == mb.ino();
        }
    }
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    false
}

fn is_usable_cli_candidate(candidate: &Path, current_exe: Option<&Path>) -> bool {
    if !candidate.is_file() {
        return false;
    }
    if let Some(exe) = current_exe
        && is_same_file(candidate, exe)
    {
        return false;
    }
    true
}

fn resolve_cli_binary_from_exe(current_exe: Option<&Path>) -> Option<PathBuf> {
    let cli_names: &[&str] = if cfg!(windows) {
        &["crosspaste-cli.exe", "crosspaste.exe"]
    } else {
        &["crosspaste-cli", "crosspaste"]
    };

    if let Some(exe) = current_exe {
        if let Some(macos_dir) = exe.parent() {
            // Packaged macOS bundle: Contents/Resources/bin/crosspaste-cli (matches Kotlin layout)
            if let Some(contents_dir) = macos_dir.parent() {
                for name in cli_names {
                    let bundled = contents_dir.join("Resources").join("bin").join(name);
                    if is_usable_cli_candidate(&bundled, Some(exe)) {
                        return Some(bundled);
                    }
                }
            }
            for name in cli_names {
                let sibling = macos_dir.join(name);
                if is_usable_cli_candidate(&sibling, Some(exe)) {
                    return Some(sibling);
                }
            }
        }

        // Dev build walk-up: look for Cargo `target/{debug,release}/crosspaste`
        let mut cursor = exe.parent();
        for _ in 0..8 {
            let Some(dir) = cursor else { break };
            for profile in ["debug", "release"] {
                for name in cli_names {
                    let candidate = dir.join("target").join(profile).join(name);
                    if is_usable_cli_candidate(&candidate, Some(exe)) {
                        return Some(candidate);
                    }
                }
            }
            cursor = dir.parent();
        }
    }

    // Fallback: current working directory `target/{debug,release}/crosspaste`
    if let Ok(cwd) = std::env::current_dir() {
        for profile in ["debug", "release"] {
            for name in cli_names {
                let candidate = cwd.join("target").join(profile).join(name);
                if is_usable_cli_candidate(&candidate, current_exe) {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

/// Computes the symlink state for `binary` and `link_path` on macOS.
pub fn compute_macos_symlink_state(binary: Option<&Path>, link_path: &Path) -> CliSymlinkState {
    let Some(binary) = binary.filter(|p| p.is_file()) else {
        return CliSymlinkState::BinaryMissing;
    };
    if binary.to_string_lossy().contains("/AppTranslocation/") {
        return CliSymlinkState::Translocated;
    }
    let meta = match fs::symlink_metadata(link_path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return CliSymlinkState::NotInstalled;
        }
        Err(_) => return CliSymlinkState::Conflict,
    };
    if !meta.file_type().is_symlink() {
        return CliSymlinkState::Conflict;
    }
    let Ok(target) = fs::read_link(link_path) else {
        return CliSymlinkState::NeedsRepair;
    };
    let resolved_target = if target.is_absolute() {
        target
    } else {
        link_path
            .parent()
            .map(|parent| parent.join(&target))
            .unwrap_or(target)
    };
    if normalize_lexical(&resolved_target) == normalize_lexical(binary) {
        CliSymlinkState::Installed
    } else {
        CliSymlinkState::NeedsRepair
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Probes current CLI installation status and (optionally) login shell resolution.
pub fn inspect_cli_tool(probe_shells: bool) -> CliToolStatus {
    let binary = resolve_default_cli_binary();
    let link_path = PathBuf::from(DEFAULT_MACOS_LINK_PATH);
    let command_name = if cfg!(windows) {
        WINDOWS_COMMAND_NAME.to_owned()
    } else {
        UNIX_COMMAND_NAME.to_owned()
    };

    let state = if cfg!(target_os = "macos") {
        compute_macos_symlink_state(binary.as_deref(), &link_path)
    } else if binary.as_deref().is_some_and(Path::is_file) {
        CliSymlinkState::ExternallyManaged
    } else {
        CliSymlinkState::BinaryMissing
    };

    let shells = if probe_shells {
        probe_shell_availability(&command_name)
    } else {
        Vec::new()
    };

    CliToolStatus {
        state,
        command_name,
        binary_path: binary.map(|p| p.to_string_lossy().into_owned()),
        link_path: link_path.to_string_lossy().into_owned(),
        shells,
    }
}

/// Installs or repairs the `/usr/local/bin/crosspaste` symlink on macOS.
pub fn install_cli_tool() -> CliInstallResult {
    let binary = resolve_default_cli_binary();
    let link_path = PathBuf::from(DEFAULT_MACOS_LINK_PATH);
    install_macos_symlink(binary.as_deref(), &link_path, osascript_install_symlink)
}

fn install_macos_symlink<F>(
    binary: Option<&Path>,
    link_path: &Path,
    escalated_install: F,
) -> CliInstallResult
where
    F: FnOnce(&Path, &Path) -> CliInstallResult,
{
    let current = compute_macos_symlink_state(binary, link_path);
    if !matches!(
        current,
        CliSymlinkState::NotInstalled | CliSymlinkState::NeedsRepair
    ) {
        return CliInstallResult::Failure;
    }
    let Some(binary) = binary else {
        return CliInstallResult::Failure;
    };

    let result = match attempt_direct_symlink_install(binary, link_path) {
        Some(direct) => direct,
        None => escalated_install(binary, link_path),
    };

    if result != CliInstallResult::Success {
        return result;
    }
    if compute_macos_symlink_state(Some(binary), link_path) == CliSymlinkState::Installed {
        CliInstallResult::Success
    } else {
        CliInstallResult::Failure
    }
}

/// Attempts direct symlink creation without privilege escalation.
/// Returns `Some(Failure)` on foreign-file conflict (must never escalate to delete it),
/// `Some(Success)` when created directly, or `None` when escalation should be attempted.
fn attempt_direct_symlink_install(binary: &Path, link_path: &Path) -> Option<CliInstallResult> {
    if let Ok(meta) = fs::symlink_metadata(link_path) {
        if !meta.file_type().is_symlink() {
            tracing::warn!(
                path = %link_path.display(),
                "A foreign file appeared at CLI link path; refusing to replace it"
            );
            return Some(CliInstallResult::Failure);
        }
        if let Err(err) = fs::remove_file(link_path) {
            tracing::info!(%err, "Direct symlink removal failed; escalating to admin prompt");
            return None;
        }
    } else if let Some(parent) = link_path.parent()
        && !parent.exists()
        && let Err(err) = fs::create_dir_all(parent)
    {
        tracing::info!(%err, "Direct link parent dir creation failed; escalating to admin prompt");
        return None;
    }

    #[cfg(unix)]
    {
        match std::os::unix::fs::symlink(binary, link_path) {
            Ok(()) => Some(CliInstallResult::Success),
            Err(err) => {
                tracing::info!(%err, "Direct symlink install failed; escalating to admin prompt");
                None
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (binary, link_path);
        Some(CliInstallResult::Failure)
    }
}

/// Escalated macOS symlink creation via `osascript` matching Kotlin `CliSymlinkService.osascriptInstall`.
fn osascript_install_symlink(cli_binary: &Path, link: &Path) -> CliInstallResult {
    let dir = link.parent().unwrap_or(link);
    let script = concat!(
        "on run argv\n",
        "set cliPath to quoted form of item 1 of argv\n",
        "set dirPath to quoted form of item 2 of argv\n",
        "set linkPath to quoted form of item 3 of argv\n",
        "set shellCmd to \"mkdir -p \" & dirPath & \"; \" & ",
        "\"if [ -L \" & linkPath & \" ]; then rm -f \" & linkPath & \"; fi; \" & ",
        "\"if [ -e \" & linkPath & \" ] || [ -L \" & linkPath & \" ]; then exit 40; fi; \" & ",
        "\"ln -s \" & cliPath & \" \" & linkPath\n",
        "do shell script shellCmd with administrator privileges\n",
        "end run",
    );

    let output = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(script)
        .arg(cli_binary.as_os_str())
        .arg(dir.as_os_str())
        .arg(link.as_os_str())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output();

    match output {
        Ok(out) => {
            let code = out.status.code().unwrap_or(-1);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let result = classify_osascript_result(code, &stderr);
            if result == CliInstallResult::Failure {
                tracing::warn!(exit_code = code, stderr = %stderr, "osascript CLI install failed");
            }
            result
        }
        Err(err) => {
            tracing::warn!(%err, "Failed to run osascript for CLI symlink install");
            CliInstallResult::Failure
        }
    }
}

/// Probes login shells to see whether `command_name` resolves on PATH.
pub fn probe_shell_availability(command_name: &str) -> Vec<ShellAvailability> {
    #[cfg(unix)]
    {
        let mut shells: Vec<&str> = ["/bin/zsh", "/bin/bash"]
            .into_iter()
            .filter(|path| Path::new(path).is_file())
            .collect();
        if shells.is_empty() {
            shells.push("/bin/sh");
        }
        let probe_cmd =
            format!("p=$(command -v {command_name}) && printf '\\n{RESOLVED_MARKER}%s\\n' \"$p\"");
        shells
            .into_iter()
            .map(|shell_path| {
                let name = Path::new(shell_path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| shell_path.to_owned());
                let resolved_path = run_shell_probe(shell_path, &probe_cmd, PROBE_TIMEOUT);
                let available = resolved_path.is_some();
                ShellAvailability {
                    shell: name,
                    resolved_path,
                    available,
                }
            })
            .collect()
    }
    #[cfg(not(unix))]
    {
        let _ = command_name;
        Vec::new()
    }
}

#[cfg(unix)]
fn run_shell_probe(shell_path: &str, probe_cmd: &str, timeout: Duration) -> Option<String> {
    let mut child = Command::new(shell_path)
        .args(["-lc", probe_cmd])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        while buf.len() < MAX_PROBE_BYTES {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let keep = (MAX_PROBE_BYTES - buf.len()).min(n);
                    buf.extend_from_slice(&chunk[..keep]);
                    let text = String::from_utf8_lossy(&buf);
                    if let Some(found) = parse_resolved_command(&text) {
                        let _ = tx.send(Some(found));
                        return;
                    }
                }
                Err(_) => break,
            }
        }
        let text = String::from_utf8_lossy(&buf);
        let _ = tx.send(parse_resolved_command(&text));
    });

    let deadline = Instant::now() + timeout;
    let remaining = deadline.saturating_duration_since(Instant::now());
    let answer = rx.recv_timeout(remaining).ok().flatten();
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_resolved_command_ignores_shell_banners() {
        let output = "Welcome to zsh!\n__CROSSPASTE_RESOLVED__/usr/local/bin/crosspaste\nbye\n";
        assert_eq!(
            parse_resolved_command(output).as_deref(),
            Some("/usr/local/bin/crosspaste")
        );
        assert_eq!(parse_resolved_command("no marker here"), None);
    }

    #[test]
    fn classify_osascript_maps_success_cancel_and_failure() {
        assert_eq!(classify_osascript_result(0, ""), CliInstallResult::Success);
        assert_eq!(
            classify_osascript_result(1, "execution error: User canceled. (-128)"),
            CliInstallResult::Cancelled
        );
        assert_eq!(
            classify_osascript_result(40, "conflict"),
            CliInstallResult::Failure
        );
    }

    #[cfg(unix)]
    #[test]
    fn macos_symlink_state_machine_and_direct_install_work() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("crosspaste");
        let other = dir.path().join("other-cli");
        let link = dir.path().join("bin").join("crosspaste");
        fs::write(&binary, b"#!/bin/sh\n").unwrap();
        fs::write(&other, b"#!/bin/sh\n").unwrap();

        assert_eq!(
            compute_macos_symlink_state(None, &link),
            CliSymlinkState::BinaryMissing
        );
        assert_eq!(
            compute_macos_symlink_state(Some(&binary), &link),
            CliSymlinkState::NotInstalled
        );

        let installed = install_macos_symlink(Some(&binary), &link, |_, _| {
            panic!("should not escalate when directory is writable")
        });
        assert_eq!(installed, CliInstallResult::Success);
        assert_eq!(
            compute_macos_symlink_state(Some(&binary), &link),
            CliSymlinkState::Installed
        );

        // Point symlink elsewhere -> NeedsRepair, then repair succeeds.
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert_eq!(
            compute_macos_symlink_state(Some(&binary), &link),
            CliSymlinkState::NeedsRepair
        );
        let repaired = install_macos_symlink(Some(&binary), &link, |_, _| {
            panic!("should not escalate on writable repair")
        });
        assert_eq!(repaired, CliInstallResult::Success);
        assert_eq!(
            compute_macos_symlink_state(Some(&binary), &link),
            CliSymlinkState::Installed
        );

        // Replace symlink with a regular file -> Conflict, must refuse without deleting.
        fs::remove_file(&link).unwrap();
        fs::write(&link, b"foreign").unwrap();
        assert_eq!(
            compute_macos_symlink_state(Some(&binary), &link),
            CliSymlinkState::Conflict
        );
        let refused = install_macos_symlink(Some(&binary), &link, |_, _| {
            panic!("must never escalate on foreign file conflict")
        });
        assert_eq!(refused, CliInstallResult::Failure);
        assert_eq!(fs::read(&link).unwrap(), b"foreign");
    }

    #[test]
    fn translocated_binary_path_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let trans_dir = dir.path().join("AppTranslocation").join("UUID").join("d");
        fs::create_dir_all(&trans_dir).unwrap();
        let bin = trans_dir.join("crosspaste");
        fs::write(&bin, b"bin").unwrap();
        let link = dir.path().join("link");
        assert_eq!(
            compute_macos_symlink_state(Some(&bin), &link),
            CliSymlinkState::Translocated
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolve_cli_binary_excludes_same_inode_gui_and_prefers_bundled_cli() {
        let dir = tempfile::tempdir().unwrap();
        let contents = dir.path().join("CrossPaste.app").join("Contents");
        let macos_dir = contents.join("MacOS");
        let res_bin_dir = contents.join("Resources").join("bin");
        fs::create_dir_all(&macos_dir).unwrap();

        let gui_exe = macos_dir.join("CrossPaste");
        fs::write(&gui_exe, b"gui-binary").unwrap();
        // On case-insensitive volumes `crosspaste` already points to `CrossPaste`; on
        // case-sensitive volumes a hardlink reproduces the identical-inode hazard.
        let lower_sibling = macos_dir.join("crosspaste");
        if !lower_sibling.exists() {
            fs::hard_link(&gui_exe, &lower_sibling).unwrap();
        }
        assert!(is_same_file(&gui_exe, &lower_sibling));
        assert!(!is_usable_cli_candidate(&lower_sibling, Some(&gui_exe)));

        // Once the bundled CLI exists at Contents/Resources/bin/crosspaste-cli, it is chosen.
        fs::create_dir_all(&res_bin_dir).unwrap();
        let bundled_cli = res_bin_dir.join("crosspaste-cli");
        fs::write(&bundled_cli, b"cli-binary").unwrap();
        assert_eq!(
            resolve_cli_binary_from_exe(Some(&gui_exe)).as_deref(),
            Some(bundled_cli.as_path())
        );
    }
}
