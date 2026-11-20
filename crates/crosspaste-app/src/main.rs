use std::ffi::OsString;
use std::process::ExitCode;

use crosspaste_app::app_module::open_with_logging;
use crosspaste_app::bootstrap::{self, Bootstrap};
use crosspaste_app::net::HostAndPort;
use crosspaste_app::{LaunchMode, ServiceHost, ServiceHostError};
use crosspaste_app::{pair_command, pin_display, send_command};
use tracing_subscriber::EnvFilter;

const HEADLESS_FLAG: &str = "--headless";

fn main() -> ExitCode {
    init_logging();

    let file_send = match send_command::parse(std::env::args_os()) {
        Ok(command) => command,
        Err(error) => {
            tracing::error!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let pair_target = match pair_target(std::env::args_os()) {
        Ok(target) => target,
        Err(e) => {
            tracing::error!("{e}");
            return ExitCode::FAILURE;
        }
    };
    if file_send.is_none() && pair_target.is_none() && !is_headless(std::env::args_os()) {
        tracing::error!(
            "the UI is not implemented yet; use {HEADLESS_FLAG}, `{} <host>[:port]`, or `{} <paste-id> <peer-id>` with the headless service running and the peer connected",
            pair_command::PAIR_COMMAND,
            send_command::SEND_COMMAND,
        );
        return ExitCode::FAILURE;
    }

    match (file_send, pair_target) {
        (Some(command), _) => {
            let runtime = match tokio::runtime::Runtime::new() {
                Ok(runtime) => runtime,
                Err(e) => {
                    tracing::error!("failed to start the async runtime: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let bootstrap = match bootstrap::bootstrap() {
                Ok(bootstrap) => bootstrap,
                Err(e) => {
                    tracing::error!("CrossPaste failed to bootstrap: {e}");
                    return ExitCode::FAILURE;
                }
            };
            runtime.block_on(send_command::run(bootstrap, command))
        }
        (_, Some(to)) => {
            let runtime = match tokio::runtime::Runtime::new() {
                Ok(runtime) => runtime,
                Err(e) => {
                    tracing::error!("failed to start the async runtime: {e}");
                    return ExitCode::FAILURE;
                }
            };
            let bootstrap = match bootstrap::bootstrap() {
                Ok(bootstrap) => bootstrap,
                Err(e) => {
                    tracing::error!("CrossPaste failed to bootstrap: {e}");
                    return ExitCode::FAILURE;
                }
            };
            runtime.block_on(run_pair(bootstrap, to))
        }
        _ => run_headless(),
    }
}

/// `crosspaste pair <host>[:port]` selects the pair command (see `pair_command`).
fn pair_target(args: impl IntoIterator<Item = OsString>) -> Result<Option<HostAndPort>, String> {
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

async fn run_pair(bootstrap: Bootstrap, to: HostAndPort) -> ExitCode {
    let Some(app) = open_with_logging(bootstrap) else {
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

/// Same switch as the Kotlin desktop: `args.contains("--headless")`.
/// Uses `OsString` so a non-UTF-8 argument cannot panic.
fn is_headless(args: impl IntoIterator<Item = OsString>) -> bool {
    args.into_iter().any(|arg| arg == HEADLESS_FLAG)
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

fn run_headless() -> ExitCode {
    let mut host = match ServiceHost::start(LaunchMode::Headless) {
        Ok(host) => host,
        Err(ServiceHostError::AlreadyRunning { running_pid }) => {
            let pid = running_pid
                .map(|pid| format!(" (pid {pid})"))
                .unwrap_or_default();
            eprintln!(
                "Error: another CrossPaste instance is already running{pid}. \
                 Only one CrossPaste process (desktop app or headless daemon) can run per user."
            );
            return ExitCode::FAILURE;
        }
        Err(error) => {
            tracing::error!("{error}");
            return ExitCode::FAILURE;
        }
    };

    let pins = host.runtime_handle().zip(host.app()).map(|(rt, app)| {
        let sessions = app
            .pairing_protocol_v3_service
            .session_store()
            .subscribe_ui_sessions();
        rt.spawn(pin_display::run(sessions))
    });
    tracing::info!("CrossPaste started in headless mode");
    host.block_on(shutdown_signal());
    if let Some(pins) = pins {
        pins.abort();
    }
    host.shutdown();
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
    fn pair_command_takes_a_target() {
        assert_eq!(pair_target(args(&["crosspaste", "--headless"])), Ok(None));
        assert_eq!(pair_target(args(&["crosspaste"])), Ok(None));
        assert_eq!(
            pair_target(args(&["crosspaste", "pair", "10.0.0.5:13200"])),
            Ok(Some(HostAndPort::new("10.0.0.5", 13200)))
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
        assert!(!is_headless(vec![bad]));
    }
}
