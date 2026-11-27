//! Endpoint discovery (`cli-endpoint.json` / `cli-endpoint.dev.json`), D5 liveness probing,
//! and auto-launch helpers (1:1 port of Kotlin `CliConfigReader.kt`, `AppReadinessChecker.kt`,
//! `AppLauncher.kt`, `AppAutoStarter.kt`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::cli::CliEndpoint;
use crate::cli::api::{CLI_DEV_ENDPOINT_FILE_NAME, CLI_ENDPOINT_FILE_NAME, CliStatusDto};
use crate::paths::{installed_default_user_dir, user_data_dir_override};

use super::transport::CliClient;

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);
const READY_POLL_INTERVAL: Duration = Duration::from_millis(500);
const READY_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppLiveness {
    Running,
    Starting,
    NotRunning,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct MinimalAppConfig {
    #[serde(default = "default_true")]
    use_default_storage_path: bool,
    #[serde(default)]
    storage_path: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct CliConfigReader {
    default_user_data_dir: PathBuf,
    dev_endpoint_active: bool,
    using_override: bool,
}

impl CliConfigReader {
    pub fn for_current_env() -> Result<Self, String> {
        if let Some(override_dir) = user_data_dir_override() {
            return Ok(Self {
                default_user_data_dir: override_dir,
                dev_endpoint_active: false,
                using_override: true,
            });
        }
        let default_dir = installed_default_user_dir()
            .map_err(|e| format!("Failed to resolve user data directory: {e}"))?;
        Ok(Self {
            default_user_data_dir: default_dir,
            dev_endpoint_active: false,
            using_override: false,
        })
    }

    pub fn new_with_dir(default_user_data_dir: PathBuf, using_override: bool) -> Self {
        Self {
            default_user_data_dir,
            dev_endpoint_active: false,
            using_override,
        }
    }

    pub fn is_dev_endpoint_active(&self) -> bool {
        self.dev_endpoint_active
    }

    pub fn set_dev_endpoint_active(&mut self, active: bool) {
        self.dev_endpoint_active = active;
    }

    pub fn resolve_user_data_path(&self) -> PathBuf {
        self.resolve_user_data_path_for(cfg!(debug_assertions), cfg!(windows))
    }

    fn resolve_user_data_path_for(&self, is_debug: bool, is_windows: bool) -> PathBuf {
        // - On Windows, `cli-endpoint.json` carries the loopback TCP bearer token and is always
        //   written inside `user_dir` (never into a custom `storagePath`).
        // - In debug builds, `paths::storage_root` ignores `storagePath` and stays in `user_dir`.
        // - In release Unix builds (including under `CROSSPASTE_USER_DATA_DIR`), `storage_root`
        //   honors `appConfig.json`'s `storagePath`, so follow it here as well.
        if is_windows || is_debug {
            return self.default_user_data_dir.clone();
        }
        let config_path = self.default_user_data_dir.join("appConfig.json");
        let cfg = fs::read_to_string(config_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<MinimalAppConfig>(&raw).ok())
            .unwrap_or_default();
        if cfg.use_default_storage_path || cfg.storage_path.trim().is_empty() {
            self.default_user_data_dir.clone()
        } else {
            PathBuf::from(cfg.storage_path)
        }
    }

    pub fn primary_endpoint_file_path(&self) -> PathBuf {
        self.resolve_user_data_path().join(CLI_ENDPOINT_FILE_NAME)
    }

    pub fn dev_endpoint_file_path(&self) -> PathBuf {
        self.default_user_data_dir.join(CLI_DEV_ENDPOINT_FILE_NAME)
    }

    pub fn resolve_endpoint_file_path(&self) -> PathBuf {
        if self.dev_endpoint_active {
            self.dev_endpoint_file_path()
        } else {
            self.primary_endpoint_file_path()
        }
    }

    pub fn read_active_endpoint(&self) -> Option<CliEndpoint> {
        read_endpoint_file(&self.resolve_endpoint_file_path())
    }
}

pub fn read_endpoint_file(path: &Path) -> Option<CliEndpoint> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<CliEndpoint>(&raw).ok()
}

pub async fn probe_liveness(config_reader: &mut CliConfigReader) -> AppLiveness {
    config_reader.set_dev_endpoint_active(false);
    let primary = read_endpoint_file(&config_reader.primary_endpoint_file_path());
    if let Some(ref ep) = primary
        && probe_endpoint(ep).await
    {
        return AppLiveness::Running;
    }
    if !config_reader.using_override
        && let Some(dev_ep) = read_endpoint_file(&config_reader.dev_endpoint_file_path())
        && probe_endpoint(&dev_ep).await
    {
        config_reader.set_dev_endpoint_active(true);
        return AppLiveness::Running;
    }
    let Some(primary) = primary else {
        return AppLiveness::NotRunning;
    };
    if is_process_alive(primary.pid) {
        AppLiveness::Starting
    } else {
        AppLiveness::NotRunning
    }
}

pub async fn wait_for_app_ready(config_reader: &mut CliConfigReader) -> bool {
    let deadline = Instant::now() + READY_TIMEOUT;
    while Instant::now() < deadline {
        if probe_liveness(config_reader).await == AppLiveness::Running {
            return true;
        }
        tokio::time::sleep(READY_POLL_INTERVAL).await;
    }
    false
}

pub async fn probe_endpoint(endpoint: &CliEndpoint) -> bool {
    let client = CliClient::new(endpoint.clone());
    match client
        .get_json::<CliStatusDto>("/cli/status", Some(PROBE_TIMEOUT))
        .await
    {
        Ok(status) => status.app_instance_id == endpoint.app_instance_id,
        Err(_) => false,
    }
}

pub fn is_process_alive(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    #[cfg(unix)]
    {
        let Ok(pid_t) = i32::try_from(pid) else {
            return false;
        };
        let rc = unsafe { libc::kill(pid_t, 0) };
        if rc == 0 {
            return true;
        }
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        let Ok(pid_u32) = u32::try_from(pid) else {
            return false;
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid_u32);
            if handle.is_null() {
                return false;
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code) != 0;
            CloseHandle(handle);
            ok && exit_code == STILL_ACTIVE as u32
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

pub fn is_gui_environment() -> bool {
    if cfg!(target_os = "macos") || cfg!(windows) {
        return true;
    }
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

/// Resolves the packaged desktop GUI application target relative to the running CLI binary.
/// Never falls back to the CLI binary itself for GUI launches.
pub fn resolve_gui_launch_target() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let resolved_exe = fs::canonicalize(&exe).unwrap_or(exe);
    resolve_gui_launch_target_from_exe(&resolved_exe)
}

pub(crate) fn resolve_gui_launch_target_from_exe(resolved_exe: &Path) -> Option<PathBuf> {
    let bin_dir = resolved_exe.parent()?;

    if cfg!(target_os = "macos") {
        // CrossPaste.app/Contents/Resources/bin/crosspaste-cli -> CrossPaste.app
        if let Some(app_bundle) = bin_dir
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            && app_bundle
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
            && app_bundle.exists()
        {
            return Some(app_bundle.to_path_buf());
        }
        let standard = PathBuf::from("/Applications/CrossPaste.app");
        if standard.exists() {
            return Some(standard);
        }
        None
    } else if cfg!(windows) {
        // Packaged WinUI 3 layout: <root>\CrossPaste.Windows.exe alongside <root>\bin\crosspaste-cli.exe
        // (also check legacy CrossPaste.exe fallback).
        for ancestor in [
            bin_dir.parent(),
            bin_dir.parent().and_then(Path::parent),
            Some(bin_dir),
        ]
        .into_iter()
        .flatten()
        {
            for exe_name in ["CrossPaste.Windows.exe", "CrossPaste.exe"] {
                let candidate = ancestor.join(exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
                let bin_candidate = ancestor.join("bin").join(exe_name);
                if bin_candidate.is_file() {
                    return Some(bin_candidate);
                }
            }
        }
        None
    } else {
        // Linux GUI shell binary is `crosspaste-linux`. Never fall back to the CLI binary itself.
        for ancestor in [
            Some(bin_dir),
            bin_dir.parent(),
            bin_dir.parent().and_then(Path::parent),
            bin_dir
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent),
        ]
        .into_iter()
        .flatten()
        {
            let direct = ancestor.join("crosspaste-linux");
            if direct.is_file() {
                return Some(direct);
            }
            let in_bin = ancestor.join("bin").join("crosspaste-linux");
            if in_bin.is_file() {
                return Some(in_bin);
            }
        }
        None
    }
}

pub fn launch_app(gui_environment: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = gui_environment;
        let Some(target) = resolve_gui_launch_target() else {
            return false;
        };
        Command::new("/usr/bin/open")
            .arg(&target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    #[cfg(target_os = "linux")]
    {
        if gui_environment {
            let Some(target) = resolve_gui_launch_target() else {
                return false;
            };
            Command::new(&target)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok()
        } else {
            let Ok(exe) = std::env::current_exe() else {
                return false;
            };
            Command::new(&exe)
                .arg("--headless")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok()
        }
    }

    #[cfg(windows)]
    {
        let _ = gui_environment;
        let Some(target) = resolve_gui_launch_target() else {
            return false;
        };
        Command::new(&target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = gui_environment;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_user_data_path_matches_platform_and_build_mode_semantics() {
        let dir = tempfile::tempdir().unwrap();
        let custom_storage = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("appConfig.json"),
            serde_json::json!({
                "useDefaultStoragePath": false,
                "storagePath": custom_storage.path().to_string_lossy(),
            })
            .to_string(),
        )
        .unwrap();

        let reader = CliConfigReader::new_with_dir(dir.path().to_path_buf(), true);
        // Debug builds always stay inside `default_user_data_dir`, matching `paths::storage_root`.
        assert_eq!(reader.resolve_user_data_path_for(true, false), dir.path());
        // Release Unix builds follow custom `storagePath` even under `CROSSPASTE_USER_DATA_DIR`.
        assert_eq!(
            reader.resolve_user_data_path_for(false, false),
            custom_storage.path()
        );
        // Windows always keeps `cli-endpoint.json` inside the private `user_dir`, never in a
        // custom storage root.
        assert_eq!(reader.resolve_user_data_path_for(false, true), dir.path());
        assert_eq!(
            reader.primary_endpoint_file_path(),
            dir.path().join(CLI_ENDPOINT_FILE_NAME)
        );
    }

    #[test]
    fn gui_launch_target_never_falls_back_to_cli_binary() {
        let dir = tempfile::tempdir().unwrap();
        let cli_bin = dir.path().join("bin").join("crosspaste");
        fs::create_dir_all(cli_bin.parent().unwrap()).unwrap();
        fs::write(&cli_bin, b"cli").unwrap();

        let resolved = resolve_gui_launch_target_from_exe(&cli_bin);
        assert_ne!(resolved.as_deref(), Some(cli_bin.as_path()));

        #[cfg(target_os = "macos")]
        {
            let bundle_cli = dir
                .path()
                .join("CrossPaste.app")
                .join("Contents")
                .join("Resources")
                .join("bin")
                .join("crosspaste-cli");
            fs::create_dir_all(bundle_cli.parent().unwrap()).unwrap();
            fs::write(&bundle_cli, b"cli").unwrap();
            assert_eq!(
                resolve_gui_launch_target_from_exe(&bundle_cli),
                Some(dir.path().join("CrossPaste.app"))
            );
        }

        #[cfg(target_os = "linux")]
        {
            assert_eq!(resolved, None);
            let gui_bin = dir.path().join("bin").join("crosspaste-linux");
            fs::write(&gui_bin, b"gui").unwrap();
            assert_eq!(resolve_gui_launch_target_from_exe(&cli_bin), Some(gui_bin));
        }

        #[cfg(windows)]
        {
            assert_eq!(resolved, None);
            let gui_bin = dir.path().join("CrossPaste.Windows.exe");
            fs::write(&gui_bin, b"gui").unwrap();
            assert_eq!(resolve_gui_launch_target_from_exe(&cli_bin), Some(gui_bin));
        }
    }
}
