use std::future::Future;
use std::io;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use ferrite_kv::config::{ConfigError, PersistenceConfig, ServerConfig};
use ferrite_kv::error::FerriteError;
use ferrite_kv::server::{connection::handle_connection, listener};
use ferrite_kv::storage::Store;
use tokio::sync::watch;
use tokio::time::{Instant, sleep};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[cfg(test)]
mod maintenance_tests;

const MAINTENANCE_DELAY: Duration = Duration::from_millis(10);
const CLOCK_WARNING_INTERVAL: Duration = Duration::from_secs(60);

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
    let persistence = PersistenceConfig::from_overrides(
        std::env::var_os("FERRITE_AOF_MODE").as_deref(),
        std::env::var_os("FERRITE_AOF_DIR").as_deref(),
        std::env::var_os("FERRITE_AOF_POLICY").as_deref(),
    )?;
    // Register before either persistent recovery or in-memory bind.
    let signal = shutdown_signal().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("failed to register shutdown signals: {error}"),
        )
    })?;
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if let Some(settings) = persistence {
        return ferrite_kv::server::persistent::run(config, settings, signal).await;
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    if persistence.is_some() {
        return Err(ConfigError::InvalidPersistence.into());
    }

    let store = Arc::new(
        Store::with_shard_count(config.storage_limits, config.storage_shards)
            .map_err(ConfigError::Storage)?,
    );
    let socket = listener::bind(&config).await?;

    let (shutdown, receiver) = watch::channel(false);
    let maintenance = maintain(Arc::clone(&store), receiver.clone());
    let handler_config = config.clone();
    let server = listener::run(socket, config, receiver.clone(), move |stream, _| {
        handle_connection(
            stream,
            handler_config.clone(),
            Arc::clone(&store),
            receiver.clone(),
        )
    });
    supervise(signal, server, maintenance, shutdown).await
}

async fn supervise(
    signal: impl Future<Output = &'static str>,
    server: impl Future<Output = Result<(), FerriteError>>,
    maintenance: impl Future<Output = ()>,
    shutdown: watch::Sender<bool>,
) -> Result<(), FerriteError> {
    tokio::pin!(server);
    // Only the listener survives selection. Drop the pinned maintenance
    // future and its store handle before polling the listener for drain.
    {
        tokio::pin!(maintenance);
        tokio::select! {
            biased;

            signal = signal => {
                info!(signal, "FerriteKV shutdown initiated");
                shutdown.send_replace(true);
            }
            result = &mut server => return result,
            () = &mut maintenance => {}
        }
    }
    server.await?;
    info!("FerriteKV shutdown complete");
    Ok(())
}

async fn maintain(store: Arc<Store>, shutdown: watch::Receiver<bool>) {
    let mut driver = store.expiration_maintenance();
    let mut last_warning = None;
    periodic(shutdown, sleep, || {
        driver.cycle();
        let now = Instant::now();
        if warning_due(last_warning, now) && driver.take_clock_failure() {
            warn!("expiration clock unavailable since previous check");
            last_warning = Some(now);
        }
    })
    .await;
}

fn warning_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|previous| now.duration_since(previous) >= CLOCK_WARNING_INTERVAL)
}

async fn periodic<D: Future<Output = ()>>(
    mut shutdown: watch::Receiver<bool>,
    mut delay: impl FnMut(Duration) -> D,
    mut cycle: impl FnMut(),
) {
    loop {
        tokio::select! {
            biased;

            _ = shutdown.wait_for(|stop| *stop) => return,
            () = delay(MAINTENANCE_DELAY) => {}
        }
        // Stop may have arrived while polling the delay.
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return;
        }
        cycle();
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
