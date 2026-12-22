//! Persistent server lifecycle. Signals must already be registered when
//! entering this path. A cancelled parent still initiates an ordered drain.
use std::{future::Future, io, sync::Arc};

use tokio::sync::oneshot;
use tracing::{info, warn};

use super::listener::BoundListener;
use crate::{
    config::{PersistenceConfig, SecurityPolicy, ServerConfig},
    error::FerriteError,
    persistence::{owner::Error, runtime::Queue},
};

struct Parent(Arc<Queue>);

impl Drop for Parent {
    fn drop(&mut self) {
        self.0.drain();
    }
}

fn failure(error: Error) -> FerriteError {
    match error {
        // ReplayError's Display limits context to the sequence and offset.
        Error::Replay(replay) => io::Error::other(format!("persistence error ({replay})")).into(),
        other => io::Error::other(other).into(),
    }
}

/// Run the executable's persistent service with a pre-registered signal.
/// Watchdog expiry terminates the process with status 1.
pub async fn run(
    config: ServerConfig,
    settings: PersistenceConfig,
    signal: impl Future<Output = &'static str>,
) -> Result<(), FerriteError> {
    run_with_policy(config, settings, signal, SecurityPolicy::default()).await
}

/// Serve using the startup policy. The owner receives only storage settings.
pub async fn run_with_policy(
    config: ServerConfig,
    settings: PersistenceConfig,
    signal: impl Future<Output = &'static str>,
    policy: SecurityPolicy,
) -> Result<(), FerriteError> {
    config.validate_with_policy(&policy)?;
    let bind = BoundListener::bind(config.clone(), policy);
    run_after_preflight(config, settings, signal, bind).await
}

async fn run_after_preflight(
    config: ServerConfig,
    settings: PersistenceConfig,
    signal: impl Future<Output = &'static str>,
    bind: impl Future<Output = Result<BoundListener, FerriteError>>,
) -> Result<(), FerriteError> {
    tokio::pin!(signal);
    tokio::select! {
        biased;
        signal = &mut signal => {
            info!(signal, "FerriteKV shutdown initiated");
            return Ok(());
        }
        () = std::future::ready(()) => {}
    }
    let queue = Queue::observed(&settings).map_err(failure)?;
    let parent = Parent(queue.clone());
    let (ready, recover) = oneshot::channel();
    let owner_config = config.clone();
    let owner = tokio::task::spawn_blocking(move || queue.supervise(owner_config, settings, ready));

    let result = serve(&parent.0, recover, signal, bind).await;
    let metrics = parent.0.metrics.clone();
    if result.is_err()
        && let Some(m) = &metrics
    {
        m.phase(crate::metrics::Field::Phase, crate::metrics::Phase::Failed);
    }
    drop(parent);
    let owner_result = owner
        .await
        .map_err(|_| failure(Error::Stopped))
        .and_then(|result| result.map_err(failure));
    if let Err(error) = owner_result {
        if let Some(m) = &metrics {
            m.phase(crate::metrics::Field::Phase, crate::metrics::Phase::Failed);
        }
        if let Err(service_error) = result {
            warn!(%service_error, "persistent service stopped before owner cleanup completed");
        }
        return Err(error);
    }
    if let Some(m) = &metrics {
        m.phase(
            crate::metrics::Field::Phase,
            if result.is_ok() {
                crate::metrics::Phase::Stopped
            } else {
                crate::metrics::Phase::Failed
            },
        );
    }
    result?;
    info!("FerriteKV shutdown complete");
    Ok(())
}

async fn serve(
    queue: &Arc<Queue>,
    ready: oneshot::Receiver<()>,
    signal: impl Future<Output = &'static str>,
    binding: impl Future<Output = Result<BoundListener, FerriteError>>,
) -> Result<(), FerriteError> {
    tokio::pin!(signal);
    let mut shutdown = queue.shutdown();
    let bind = async {
        ready.await.map_err(|_| failure(Error::Stopped))?;
        binding.await
    };
    let socket = tokio::select! {
        biased;
        signal = &mut signal => {
            queue.drain();
            info!(signal, "FerriteKV shutdown initiated");
            return Ok(());
        }
        _ = shutdown.wait_for(|stop| *stop) => return Err(failure(Error::Stopped)),
        result = bind => result?,
    };

    let server = socket.run_persistent(queue.clone());
    tokio::pin!(server);
    tokio::select! {
        biased;
        signal = &mut signal => {
            queue.drain();
            info!(signal, "FerriteKV shutdown initiated");
            server.await
        }
        result = &mut server => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::ConfigError,
        persistence::owner::{Durability, FileOwner, OpenMode},
    };
    use std::{
        fs,
        os::unix::fs::DirBuilderExt,
        path::PathBuf,
        task::{Context, Waker},
        time::Duration,
    };

    struct PrivateDirectory(PathBuf);

    impl PrivateDirectory {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let root = std::env::var_os("FERRITE_TEST_EXT4_ROOT")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            let path = root.join(format!(
                "ferrite-exposure-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for PrivateDirectory {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[tokio::test]
    async fn observed_shutdown_prevents_owner_creation_and_bind() {
        let directory = PrivateDirectory::new();
        let settings = PersistenceConfig {
            directory: directory.0.clone(),
            mode: OpenMode::Initialize,
            policy: Durability::Always,
            format: crate::persistence::Format::V1,
            memory: Default::default(),
        };
        let config = ServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            ..ServerConfig::default()
        };
        let result = run_after_preflight(config, settings, std::future::ready("test"), async {
            panic!("binding polled after cutoff")
        })
        .await;
        assert!(result.is_ok());
        assert!(fs::read_dir(&directory.0).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn legacy_runner_rejects_external_config_before_owner_startup() {
        let directory = PrivateDirectory::new();
        let settings = PersistenceConfig {
            directory: directory.0.clone(),
            mode: OpenMode::Initialize,
            policy: Durability::Always,
            format: crate::persistence::Format::V1,
            memory: Default::default(),
        };
        let config = ServerConfig {
            bind_addr: "10.0.0.1:6379".parse().unwrap(),
            ..ServerConfig::default()
        };
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            run(config, settings, std::future::pending()),
        )
        .await
        .unwrap();
        assert!(matches!(
            result,
            Err(FerriteError::Configuration(
                ConfigError::NonLoopbackBindAddress
            ))
        ));
        assert!(fs::read_dir(&directory.0).unwrap().next().is_none());
    }

    #[tokio::test]
    async fn actual_endpoint_failure_after_recovery_joins_owner_and_preserves_pair() {
        for policy in [Durability::Always, Durability::Everysec, Durability::Never] {
            for at_entry in [false, true] {
                let directory = PrivateDirectory::new();
                let config = ServerConfig {
                    bind_addr: "127.0.0.1:0".parse().unwrap(),
                    ..ServerConfig::default()
                };
                let security = SecurityPolicy::synthetic();
                config.validate_with_policy(&security).unwrap();
                for mode in [OpenMode::Initialize, OpenMode::Reopen] {
                    let settings = PersistenceConfig {
                        directory: directory.0.clone(),
                        mode,
                        policy,
                        format: crate::persistence::Format::V1,
                        memory: Default::default(),
                    };
                    let binding = async {
                        assert!(directory.0.join("data.aof").is_file());
                        assert!(directory.0.join("data.meta").is_file());
                        BoundListener::mismatched_loopback(
                            config.clone(),
                            security.clone(),
                            at_entry,
                        )
                        .await
                    };
                    let result = tokio::time::timeout(
                        Duration::from_secs(10),
                        run_after_preflight(
                            config.clone(),
                            settings,
                            std::future::pending(),
                            binding,
                        ),
                    )
                    .await
                    .unwrap();
                    assert!(matches!(
                        result,
                        Err(FerriteError::Configuration(ConfigError::InvalidSecurity))
                    ));
                    // Reopening proves the owner released its lock and left a valid pair.
                    let mut owner = FileOwner::open(
                        &directory.0,
                        OpenMode::Reopen,
                        policy,
                        config.storage_limits,
                        config.storage_shards,
                    )
                    .unwrap();
                    if mode == OpenMode::Initialize {
                        owner.set(b"k", b"v").unwrap();
                    } else {
                        assert_eq!(owner.get(b"k").unwrap().unwrap().as_ref(), b"v");
                    }
                    owner.close().unwrap();
                }
            }
        }
    }

    #[tokio::test]
    async fn signal_during_recovery_wins_over_simultaneous_readiness() {
        let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let config = ServerConfig {
            bind_addr: occupied.local_addr().unwrap(),
            ..ServerConfig::default()
        };
        let queue = Queue::new().unwrap();
        let (ready, recovery) = oneshot::channel();
        let (signal, stopping) = oneshot::channel();
        let mut service = Box::pin(serve(
            &queue,
            recovery,
            async { stopping.await.unwrap() },
            BoundListener::bind(config, SecurityPolicy::default()),
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(service.as_mut().poll(&mut cx).is_pending());
        signal.send("test").unwrap();
        ready.send(()).unwrap();
        // A bind attempt here would fail with AddrInUse.
        assert!(matches!(
            service.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(()))
        ));
        assert!(*queue.shutdown().borrow());
    }

    #[test]
    fn parent_loss_signals_shutdown_without_owner_capacity() {
        let queue = Queue::new().unwrap();
        let parent = Parent(queue.clone());
        let shutdown = queue.shutdown();
        drop(parent);
        assert!(*shutdown.borrow());
    }
}
