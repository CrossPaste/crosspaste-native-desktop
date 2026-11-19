mod app_info_factory;
mod app_lock;
mod app_module;
mod app_startup;
mod bootstrap;
mod config;
mod device;
mod endpoint_info_factory;
mod metadata;
// The client side (pairing initiator) is driven by the UI, which does not exist yet.
#[allow(dead_code)]
mod net;
// The initiator role and the acceptance window controls are driven by the UI.
mod pair_command;
#[allow(dead_code)]
mod pairing;
// Local clipboard capture.
mod paste;
mod paths;
mod persist;
mod pid_file;
// The acceptor's PIN until the UI shows it.
mod pin_display;
mod platform_utils;
// Trusted-key queries come with sync.
#[allow(dead_code)]
mod secure;
mod secure_store;
mod send_command;
mod striped_mutex;
mod terminal_text;
// The handler queries and manual resolves are driven by the UI, mDNS, and sync.
#[allow(dead_code)]
mod sync;
mod ui_service;

use std::ffi::OsString;
use std::process::ExitCode;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use tracing_subscriber::EnvFilter;

const HEADLESS_FLAG: &str = "--headless";
const MINIMIZE_FLAG: &str = "--minimize";

#[derive(Debug, PartialEq, Eq)]
enum LaunchMode {
    SendFile(send_command::SendFile),
    Pair(net::HostAndPort),
    Headless,
    Gui { minimize: bool },
}

fn main() -> ExitCode {
    init_logging();

    let mode = match parse_launch_mode(std::env::args_os()) {
        Ok(mode) => mode,
        Err(error) => {
            tracing::error!("{error}");
            return ExitCode::FAILURE;
        }
    };

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            tracing::error!("failed to start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };

    match mode {
        LaunchMode::SendFile(command) => {
            let bootstrap = match bootstrap::bootstrap() {
                Ok(bootstrap) => bootstrap,
                Err(e) => {
                    tracing::error!("CrossPaste failed to bootstrap: {e}");
                    return ExitCode::FAILURE;
                }
            };
            runtime.block_on(send_command::run(bootstrap, command))
        }
        LaunchMode::Pair(to) => {
            let bootstrap = match bootstrap::bootstrap() {
                Ok(bootstrap) => bootstrap,
                Err(e) => {
                    tracing::error!("CrossPaste failed to bootstrap: {e}");
                    return ExitCode::FAILURE;
                }
            };
            runtime.block_on(run_pair(bootstrap, to))
        }
        LaunchMode::Headless => {
            let single = match resolve_single_instance(true, bootstrap::bootstrap_single_instance())
            {
                Ok(single) => single,
                Err(code) => return code,
            };
            runtime.block_on(run_headless(single))
        }
        LaunchMode::Gui { minimize } => {
            let single =
                match resolve_single_instance(false, bootstrap::bootstrap_single_instance()) {
                    Ok(single) => single,
                    Err(code) => return code,
                };
            run_gui(runtime, single, minimize)
        }
    }
}

fn parse_launch_mode(args: impl IntoIterator<Item = OsString>) -> Result<LaunchMode, String> {
    let args: Vec<OsString> = args.into_iter().collect();
    if let Some(command) = send_command::parse(args.iter().cloned())? {
        return Ok(LaunchMode::SendFile(command));
    }
    if let Some(target) = pair_target(args.iter().cloned())? {
        return Ok(LaunchMode::Pair(target));
    }
    if is_headless(args.iter().cloned()) {
        return Ok(LaunchMode::Headless);
    }
    Ok(LaunchMode::Gui {
        minimize: is_minimize(args),
    })
}

/// Maps single-instance bootstrap results to the Kotlin exit-code contract:
/// - GUI second instance exits silently with code 0 (`CrossPaste.kt:293`).
/// - Headless second instance prints an error to stderr and exits with code 1 (`CrossPaste.kt:285-291`).
fn resolve_single_instance(
    headless: bool,
    result: Result<bootstrap::SingleInstanceBootstrap, bootstrap::BootstrapError>,
) -> Result<bootstrap::SingleInstanceBootstrap, ExitCode> {
    match result {
        Ok(single) => Ok(single),
        Err(bootstrap::BootstrapError::AlreadyRunning { running_pid }) => {
            if headless {
                let pid = running_pid
                    .map(|pid| format!(" (pid {pid})"))
                    .unwrap_or_default();
                eprintln!(
                    "Error: another CrossPaste instance is already running{pid}. \
                     Only one CrossPaste process (desktop app or headless daemon) can run per user."
                );
                Err(ExitCode::FAILURE)
            } else {
                tracing::debug!(
                    running_pid = running_pid.as_deref().unwrap_or("unknown"),
                    "Another CrossPaste instance is already running; exiting silently"
                );
                Err(ExitCode::SUCCESS)
            }
        }
        Err(bootstrap::BootstrapError::Io(e)) => {
            tracing::error!("CrossPaste failed to bootstrap: {e}");
            Err(ExitCode::FAILURE)
        }
    }
}

/// `crosspaste pair <host>[:port]` selects the pair command (see `pair_command`).
fn pair_target(
    args: impl IntoIterator<Item = OsString>,
) -> Result<Option<net::HostAndPort>, String> {
    let mut args = args.into_iter().skip(1);
    if args
        .next()
        .is_none_or(|arg| arg != pair_command::PAIR_COMMAND)
    {
        return Ok(None);
    }
    let usage = || {
        format!(
            "usage: crosspaste {} <host>[:port]",
            pair_command::PAIR_COMMAND
        )
    };
    let target = args.next().ok_or_else(usage)?;
    if args.next().is_some() {
        return Err(usage());
    }
    let target = target.to_str().ok_or_else(usage)?;
    pair_command::parse_target(target).map(Some)
}

async fn run_pair(bootstrap: bootstrap::Bootstrap, to: net::HostAndPort) -> ExitCode {
    let Some(app) = app_module(bootstrap) else {
        return ExitCode::FAILURE;
    };
    match pair_command::run_pair(&app, &to).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn app_module(bootstrap: bootstrap::Bootstrap) -> Option<app_module::AppModule> {
    let data_dir = bootstrap.data_dir.clone();
    app_module::AppModule::new(bootstrap)
        .inspect_err(|e| {
            tracing::error!(
                "CrossPaste failed to open the database in {}: {e}",
                data_dir.display()
            )
        })
        .ok()
}

/// Same switch as the Kotlin desktop: `args.contains("--headless")`.
/// Uses `OsString` so a non-UTF-8 argument cannot panic.
fn is_headless(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter().any(|arg| arg == HEADLESS_FLAG)
}

/// Launch-at-login switch passed by macOS LaunchAgent plists (both Kotlin-migrated and Rust-created).
/// Uses `OsString` so a non-UTF-8 argument cannot panic.
fn is_minimize(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter().any(|arg| arg == MINIMIZE_FLAG)
}

/// Logs go to stderr so stdout stays free for CLI output.
fn init_logging() {
    let (filter, invalid) = match EnvFilter::try_from_default_env() {
        Ok(filter) => (filter, None),
        Err(e) => {
            let invalid = std::env::var_os(EnvFilter::DEFAULT_ENV).map(|_| e);
            (EnvFilter::new("info"), invalid)
        }
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    if let Some(e) = invalid {
        tracing::warn!(
            "invalid {}, falling back to info: {e}",
            EnvFilter::DEFAULT_ENV
        );
    }
}

fn run_gui(
    runtime: tokio::runtime::Runtime,
    single: bootstrap::SingleInstanceBootstrap,
    minimize: bool,
) -> ExitCode {
    let (bootstrap, mut app_lock) = single.into_parts();
    let enable_auto_start_up = bootstrap.config.enable_auto_start_up;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        app_instance_id = %bootstrap.app_instance_id,
        user_dir = %bootstrap.user_dir.display(),
        data_dir = %bootstrap.data_dir.display(),
        minimize,
        "CrossPaste starting in GUI mode"
    );
    let Some(mut app) = app_module(bootstrap) else {
        app_lock.release_lock();
        return ExitCode::FAILURE;
    };
    if let Err(e) = runtime.block_on(app.start_gui()) {
        tracing::error!("CrossPaste failed to start: {e}");
        runtime.block_on(app.shutdown());
        drop(app);
        app_lock.release_lock();
        return ExitCode::FAILURE;
    }

    // Kotlin `CrossPaste.kt` (!headless): reconcile OS login-item registration with config.
    // Debug builds are a no-op inside `DesktopAppStartUpService`.
    match app_startup::DesktopAppStartUpService::for_current_app() {
        Ok(startup_service) => startup_service.follow_config(enable_auto_start_up),
        Err(e) => tracing::warn!("Failed to initialize auto-startup service: {e}"),
    }

    let ui_service = app.ui_service(runtime.handle().clone());
    let ui_result = crosspaste_ui::run(ui_service.clone(), crosspaste_ui::UiOptions { minimize });
    drop(ui_service);

    runtime.block_on(app.shutdown());
    drop(app);
    app_lock.release_lock();

    match ui_result {
        Ok(()) => {
            tracing::info!("CrossPaste stopped");
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!("CrossPaste UI exited with an error: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn run_headless(single: bootstrap::SingleInstanceBootstrap) -> ExitCode {
    let (bootstrap, mut app_lock) = single.into_parts();
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        app_instance_id = %bootstrap.app_instance_id,
        user_dir = %bootstrap.user_dir.display(),
        data_dir = %bootstrap.data_dir.display(),
        sign_public_key = STANDARD.encode(bootstrap.secure_key_pair.sign_public_key_bytes()),
        crypt_public_key = STANDARD.encode(bootstrap.secure_key_pair.crypt_public_key_bytes()),
        "CrossPaste starting in headless mode"
    );
    let Some(mut app) = app_module(bootstrap) else {
        app_lock.release_lock();
        return ExitCode::FAILURE;
    };
    if let Err(e) = app.start().await {
        tracing::error!("CrossPaste failed to start: {e}");
        app.shutdown().await;
        drop(app);
        app_lock.release_lock();
        return ExitCode::FAILURE;
    }
    let pins = tokio::spawn(pin_display::run(
        app.pairing_protocol_v3_service
            .session_store()
            .subscribe_ui_sessions(),
    ));
    tracing::info!("CrossPaste started in headless mode");
    shutdown_signal().await;
    pins.abort();
    app.shutdown().await;
    drop(app);
    app_lock.release_lock();
    tracing::info!("CrossPaste stopped");
    ExitCode::SUCCESS
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::error!("failed to listen for Ctrl-C: {e}");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(e) => {
                tracing::error!("failed to listen for SIGTERM: {e}");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn headless_flag_anywhere_in_args() {
        assert!(is_headless(args(&["crosspaste", "--headless"])));
        assert!(is_headless(args(&["crosspaste", "x", "--headless", "y"])));
    }

    #[test]
    fn no_headless_flag() {
        assert!(!is_headless(args(&["crosspaste"])));
        assert!(!is_headless(args(&[
            "crosspaste",
            "--headless=true",
            "headless"
        ])));
    }

    #[test]
    fn minimize_flag_anywhere_in_args() {
        assert!(is_minimize(args(&["crosspaste", "--minimize"])));
        assert!(is_minimize(args(&["crosspaste", "x", "--minimize", "y"])));
    }

    #[test]
    fn no_minimize_flag() {
        assert!(!is_minimize(args(&["crosspaste"])));
        assert!(!is_minimize(args(&[
            "crosspaste",
            "--minimize=true",
            "minimize"
        ])));
    }

    #[test]
    fn parse_launch_mode_routes_cli_and_gui() {
        assert_eq!(
            parse_launch_mode(args(&["crosspaste"])),
            Ok(LaunchMode::Gui { minimize: false })
        );
        assert_eq!(
            parse_launch_mode(args(&["crosspaste", "--minimize"])),
            Ok(LaunchMode::Gui { minimize: true })
        );
        assert_eq!(
            parse_launch_mode(args(&["crosspaste", "--headless"])),
            Ok(LaunchMode::Headless)
        );
        assert_eq!(
            parse_launch_mode(args(&["crosspaste", "--headless", "--minimize"])),
            Ok(LaunchMode::Headless)
        );
        assert_eq!(
            parse_launch_mode(args(&["crosspaste", "pair", "10.0.0.5:13200"])),
            Ok(LaunchMode::Pair(net::HostAndPort::new("10.0.0.5", 13200)))
        );
    }

    #[test]
    fn resolve_single_instance_exits_silently_for_gui_and_fails_for_headless() {
        let gui_conflict = resolve_single_instance(
            false,
            Err(bootstrap::BootstrapError::AlreadyRunning {
                running_pid: Some("12345".into()),
            }),
        );
        assert_eq!(gui_conflict.err(), Some(ExitCode::SUCCESS));

        let headless_conflict = resolve_single_instance(
            true,
            Err(bootstrap::BootstrapError::AlreadyRunning {
                running_pid: Some("12345".into()),
            }),
        );
        assert_eq!(headless_conflict.err(), Some(ExitCode::FAILURE));

        let io_failure = resolve_single_instance(
            false,
            Err(bootstrap::BootstrapError::Io(std::io::Error::other("boom"))),
        );
        assert_eq!(io_failure.err(), Some(ExitCode::FAILURE));
    }

    #[test]
    fn pair_command_takes_a_target() {
        assert_eq!(pair_target(args(&["crosspaste", "--headless"])), Ok(None));
        assert_eq!(pair_target(args(&["crosspaste"])), Ok(None));
        assert_eq!(
            pair_target(args(&["crosspaste", "pair", "10.0.0.5:13200"])),
            Ok(Some(net::HostAndPort::new("10.0.0.5", 13200)))
        );
        assert!(pair_target(args(&["crosspaste", "pair"])).is_err());
        assert!(pair_target(args(&["crosspaste", "pair", "h", "extra"])).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_argument_does_not_panic() {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![0xff, 0xfe]);
        assert!(is_headless(vec![bad.clone(), OsString::from("--headless")]));
        assert!(!is_headless(vec![bad.clone()]));
        assert!(is_minimize(vec![bad.clone(), OsString::from("--minimize")]));
        assert!(!is_minimize(vec![bad]));
    }
}
