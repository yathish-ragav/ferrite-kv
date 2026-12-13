use std::future::Future;
use std::io;
use std::process::ExitCode;
use std::sync::Arc;

use ferrite_kv::config::{ConfigError, ServerConfig};
use ferrite_kv::error::FerriteError;
use ferrite_kv::server::{connection::handle_connection, listener};
use ferrite_kv::storage::Store;
use tokio::sync::watch;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    tracing_subscriber::fmt().with_env_filter(filter).init();

    match run_server().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("FerriteKV: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run_server() -> Result<(), FerriteError> {
    let config = ServerConfig::from_overrides(
        std::env::var_os("FERRITE_BIND_ADDR").as_deref(),
        std::env::var_os("FERRITE_SHARD_COUNT").as_deref(),
    )?;
    let store = Arc::new(
        Store::with_shard_count(config.storage_limits, config.storage_shards)
            .map_err(ConfigError::Storage)?,
    );
    // Register before binding, since bind logs the actual address.
    let signal = shutdown_signal().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("failed to register shutdown signals: {error}"),
        )
    })?;
    let socket = listener::bind(&config).await?;

    let (shutdown, receiver) = watch::channel(false);
    let handler_config = config.clone();
    let server = listener::run(socket, config, receiver.clone(), move |stream, _| {
        handle_connection(
            stream,
            handler_config.clone(),
            Arc::clone(&store),
            receiver.clone(),
        )
    });
    tokio::pin!(server);

    tokio::select! {
        biased;

        signal = signal => {
            info!(signal, "FerriteKV shutdown initiated");
            shutdown.send_replace(true);
            server.await?;
            info!("FerriteKV shutdown complete");
            Ok(())
        }
        result = &mut server => result,
    }
}

#[cfg(unix)]
fn shutdown_signal() -> io::Result<impl Future<Output = &'static str>> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(async move {
        tokio::select! {
            _ = interrupt.recv() => "SIGINT",
            _ = terminate.recv() => "SIGTERM",
        }
    })
}

#[cfg(windows)]
fn shutdown_signal() -> io::Result<impl Future<Output = &'static str>> {
    let mut interrupt = tokio::signal::windows::ctrl_c()?;
    Ok(async move {
        interrupt.recv().await;
        "Ctrl+C"
    })
}
