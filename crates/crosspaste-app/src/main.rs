use std::process::ExitCode;

use tracing_subscriber::EnvFilter;

const HEADLESS_FLAG: &str = "--headless";

fn main() -> ExitCode {
    init_logging();

    // Same switch as the Kotlin desktop: `args.contains("--headless")`.
    let headless = std::env::args().any(|arg| arg == HEADLESS_FLAG);
    if !headless {
        tracing::error!("the UI is not implemented yet; run with {HEADLESS_FLAG}");
        return ExitCode::FAILURE;
    }

    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            tracing::error!("failed to start the async runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(run_headless());
    ExitCode::SUCCESS
}

fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

async fn run_headless() {
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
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
