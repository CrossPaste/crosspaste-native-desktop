mod config;
mod device;
mod metadata;
mod paths;
mod persist;

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use tracing_subscriber::EnvFilter;

const HEADLESS_FLAG: &str = "--headless";

fn main() -> ExitCode {
    init_logging();

    if !is_headless(std::env::args_os()) {
        tracing::error!("the UI is not implemented yet; run with {HEADLESS_FLAG}");
        return ExitCode::FAILURE;
    }

    let bootstrap = match bootstrap() {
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
    runtime.block_on(run_headless(bootstrap));
    ExitCode::SUCCESS
}

/// What startup resolved before any service runs (Kotlin `CrossPaste.bootstrap`).
struct Bootstrap {
    user_dir: PathBuf,
    data_dir: PathBuf,
    app_instance_id: String,
}

fn bootstrap() -> io::Result<Bootstrap> {
    let user_dir = paths::user_dir()?;
    std::fs::create_dir_all(&user_dir)?;
    let config_persist = persist::OneFilePersist::new(user_dir.join(config::CONFIG_FILE_NAME));
    let metadata_persist =
        persist::OneFilePersist::new(user_dir.join(metadata::METADATA_FILE_NAME));

    metadata::migrate_app_instance_id_if_needed(&metadata_persist, &config_persist)?;
    let app_instance_id = metadata::load_or_create_app_instance_id(
        &metadata_persist,
        device::create_app_instance_id,
    )?;
    let storage_config = config::load_storage_config(&config_persist);
    let data_dir = paths::data_dir(&paths::storage_root(&user_dir, &storage_config));
    std::fs::create_dir_all(&data_dir)?;

    Ok(Bootstrap {
        user_dir,
        data_dir,
        app_instance_id,
    })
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

async fn run_headless(bootstrap: Bootstrap) {
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        app_instance_id = %bootstrap.app_instance_id,
        user_dir = %bootstrap.user_dir.display(),
        data_dir = %bootstrap.data_dir.display(),
        "CrossPaste started in headless mode"
    );
    shutdown_signal().await;
    tracing::info!("CrossPaste stopped");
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
