mod app_info_factory;
mod app_module;
mod bootstrap;
mod config;
mod device;
mod metadata;
// The client side (pairing initiator) is driven by the UI, which does not exist yet.
#[allow(dead_code)]
mod net;
// The initiator role and the acceptance window controls are driven by the UI.
#[allow(dead_code)]
mod pairing;
mod paths;
mod persist;
// Trusted-key queries come with sync.
#[allow(dead_code)]
mod secure;
mod secure_store;

use std::ffi::OsString;
use std::process::ExitCode;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use tracing_subscriber::EnvFilter;

const HEADLESS_FLAG: &str = "--headless";

fn main() -> ExitCode {
    init_logging();

    if !is_headless(std::env::args_os()) {
        tracing::error!("the UI is not implemented yet; run with {HEADLESS_FLAG}");
        return ExitCode::FAILURE;
    }

    let bootstrap = match bootstrap::bootstrap() {
        Ok(bootstrap) => bootstrap,
        Err(e) => {
            tracing::error!("CrossPaste failed to bootstrap: {e}");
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
    runtime.block_on(run_headless(bootstrap))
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

async fn run_headless(bootstrap: bootstrap::Bootstrap) -> ExitCode {
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        app_instance_id = %bootstrap.app_instance_id,
        user_dir = %bootstrap.user_dir.display(),
        data_dir = %bootstrap.data_dir.display(),
        sign_public_key = STANDARD.encode(bootstrap.secure_key_pair.sign_public_key_bytes()),
        crypt_public_key = STANDARD.encode(bootstrap.secure_key_pair.crypt_public_key_bytes()),
        "CrossPaste starting in headless mode"
    );
    let app = match app_module::AppModule::new(bootstrap) {
        Ok(app) => app,
        Err(e) => {
            tracing::error!("CrossPaste failed to create its services: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = app.start().await {
        tracing::error!("CrossPaste failed to start: {e}");
        app.shutdown().await;
        return ExitCode::FAILURE;
    }
    tracing::info!("CrossPaste started in headless mode");
    shutdown_signal().await;
    app.shutdown().await;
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

    #[cfg(unix)]
    #[test]
    fn non_utf8_argument_does_not_panic() {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![0xff, 0xfe]);
        assert!(is_headless(vec![bad.clone(), OsString::from("--headless")]));
        assert!(!is_headless(vec![bad]));
    }
}
