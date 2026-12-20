use std::future::Future;
use std::io;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use ferrite_kv::config::{
    ConfigError, PersistenceConfig, SecurityPolicy, ServerConfig, configure_memory,
};
use ferrite_kv::error::FerriteError;
use ferrite_kv::server::listener::BoundListener;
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
    let allow_external = std::env::var_os("FERRITE_ALLOW_EXTERNAL");
    let config = ServerConfig::from_startup_overrides(
        std::env::var_os("FERRITE_BIND_ADDR").as_deref(),
        std::env::var_os("FERRITE_SHARD_COUNT").as_deref(),
        allow_external.as_deref(),
    )?;
    let mut persistence = PersistenceConfig::from_overrides(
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
    let password_file = std::env::var_os("FERRITE_PASSWORD_FILE");
    let literal_password = std::env::var_os("FERRITE_PASSWORD");
    tokio::pin!(signal);
    let requires_file_io = password_file.is_some() && literal_password.is_none();
    let max_memory = std::env::var_os("FERRITE_MAX_MEMORY_BYTES");
    let eviction = std::env::var_os("FERRITE_EVICTION_POLICY");
    let format = std::env::var_os("FERRITE_AOF_FORMAT");
    let load = move || {
        let policy = SecurityPolicy::from_overrides(
            password_file.as_deref(),
            literal_password.as_deref(),
            allow_external.as_deref(),
            persistence.as_ref(),
        )?;
        config.validate_with_policy(&policy)?;
        let memory = configure_memory(
            max_memory.as_deref(),
            eviction.as_deref(),
            format.as_deref(),
            persistence.as_mut(),
        )?;
        Ok::<_, ConfigError>((config, persistence, policy, memory))
    };
    let load = async move {
        if requires_file_io {
            tokio::task::spawn_blocking(load)
                .await
                .map_err(|_| ConfigError::InvalidSecurity)?
        } else {
            load()
        }
    };
    let (config, persistence, policy, memory) = tokio::select! {
        biased;
        signal = &mut signal => {
            info!(signal, "FerriteKV shutdown initiated");
            return Ok(());
        }
        result = load => result?,
    };
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if let Some(settings) = persistence {
        return ferrite_kv::server::persistent::run_with_policy(config, settings, signal, policy)
            .await;
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    if persistence.is_some() {
        return Err(ConfigError::InvalidPersistence.into());
    }

    let store = Arc::new(
        Store::with_memory_policy(config.storage_limits, config.storage_shards, memory)
            .map_err(ConfigError::Storage)?,
    );
    let socket = tokio::select! {
        biased;
        signal = &mut signal => {
            info!(signal, "FerriteKV shutdown initiated");
            return Ok(());
        }
        result = BoundListener::bind(config, policy) => result?,
    };

    let (shutdown, receiver) = watch::channel(false);
    let maintenance = maintain(Arc::clone(&store), receiver.clone());
    let server = socket.run_memory(store, receiver);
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
