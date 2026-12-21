use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};
use tracing::{debug, error, info, warn};

use super::connection::{self, Database};
use crate::config::{ConfigError, SecurityPolicy, ServerConfig};
use crate::error::FerriteError;
use crate::storage::Store;

/// Bind a TCP listener after validating the server configuration.
pub async fn bind(config: &ServerConfig) -> Result<TcpListener, FerriteError> {
    config.validate().map_err(FerriteError::Configuration)?;

    let listener = TcpListener::bind(config.bind_addr).await?;

    let address = listener.local_addr()?;
    validate_actual(config.bind_addr, address)?;
    info!(%address, "TCP listener bound");

    Ok(listener)
}

/// A listener bound with its immutable startup policy. Only fixed FerriteKV
/// handlers can consume it; neither its socket nor its policy can be replaced.
pub struct BoundListener {
    listener: TcpListener,
    config: ServerConfig,
    policy: SecurityPolicy,
    endpoint: SocketAddr,
}

impl BoundListener {
    /// Bind for policy-aware serving after the caller's startup preflight.
    pub async fn bind(config: ServerConfig, policy: SecurityPolicy) -> Result<Self, FerriteError> {
        config.validate_with_policy(&policy)?;
        let listener = TcpListener::bind(config.bind_addr).await?;
        Self::from_bound(listener, config, policy)
    }

    fn from_bound(
        listener: TcpListener,
        config: ServerConfig,
        policy: SecurityPolicy,
    ) -> Result<Self, FerriteError> {
        let endpoint =
            validate_policy_endpoint(config.bind_addr, listener.local_addr(), |actual| {
                policy.validate_endpoint(actual)
            })?;
        Ok(Self {
            listener,
            config,
            policy,
            endpoint,
        })
    }

    #[cfg(test)]
    pub(super) async fn mismatched_loopback(
        mut config: ServerConfig,
        policy: SecurityPolicy,
        at_entry: bool,
    ) -> Result<Self, FerriteError> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let actual = listener.local_addr()?;
        let other = SocketAddr::from(([127, 0, 0, 2], actual.port()));
        if at_entry {
            config.bind_addr = actual;
            let mut bound = Self::from_bound(listener, config, policy)?;
            bound.endpoint = other;
            Ok(bound)
        } else {
            config.bind_addr = other;
            Self::from_bound(listener, config, policy)
        }
    }

    /// Serve the shared store using the bound policy and normal connection gate.
    pub async fn run_memory(
        self,
        store: Arc<Store>,
        shutdown: watch::Receiver<bool>,
    ) -> Result<(), FerriteError> {
        self.run_database(Backend::Memory(store), shutdown).await
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(super) async fn run_persistent(
        self,
        queue: Arc<crate::persistence::runtime::Queue>,
    ) -> Result<(), FerriteError> {
        let shutdown = queue.shutdown();
        self.run_database(Backend::Persistent(queue), shutdown)
            .await
    }

    async fn run_database(
        self,
        backend: Backend,
        shutdown: watch::Receiver<bool>,
    ) -> Result<(), FerriteError> {
        let Self {
            listener,
            config,
            policy,
            endpoint,
        } = self;
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return Ok(());
        }
        let actual = validate_policy_endpoint(config.bind_addr, listener.local_addr(), |actual| {
            policy.validate_endpoint(actual)
        })?;
        if actual != endpoint {
            return Err(ConfigError::InvalidSecurity.into());
        }
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            return Ok(());
        }
        info!(address = %endpoint, "TCP listener bound");
        let handler_config = config.clone();
        let handler_shutdown = shutdown.clone();
        accept_loop(
            listener,
            config,
            shutdown,
            endpoint,
            move |stream, _, accepted_at| {
                let backend = backend.clone();
                let config = handler_config.clone();
                let policy = policy.clone();
                let shutdown = handler_shutdown.clone();
                async move {
                    let database = match &backend {
                        Backend::Memory(store) => Database::Memory(store),
                        #[cfg(all(target_os = "linux", target_env = "gnu"))]
                        Backend::Persistent(queue) => Database::Persistent(queue),
                    };
                    connection::handle_bound(
                        stream,
                        &config,
                        database,
                        shutdown,
                        &policy,
                        accepted_at,
                        endpoint,
                    )
                    .await;
                }
            },
        )
        .await
    }
}

#[derive(Clone)]
enum Backend {
    Memory(Arc<Store>),
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    Persistent(Arc<crate::persistence::runtime::Queue>),
}

/// Run the TCP accept loop.
///
/// A semaphore permit is acquired before accepting a connection.
/// This ensures that the number of admitted connection tasks never
/// exceeds the configured connection limit.
///
/// Accepted streams are configured with TCP_NODELAY before handler dispatch.
/// Each connection handler owns its TCP stream and its semaphore permit.
/// On shutdown, the listening socket closes before active handlers drain.
/// After the grace period, Tokio aborts remaining handlers when they yield.
/// A blocking handler can delay shutdown beyond the grace period.
pub async fn run<F, Fut>(
    listener: TcpListener,
    config: ServerConfig,
    shutdown: watch::Receiver<bool>,
    handler: F,
) -> Result<(), FerriteError>
where
    F: Fn(TcpStream, SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    run_with_accept_time(listener, config, shutdown, move |stream, peer, _| {
        handler(stream, peer)
    })
    .await
}

fn validate_actual(requested: SocketAddr, actual: SocketAddr) -> Result<(), ConfigError> {
    if !actual.ip().is_loopback() {
        return Err(ConfigError::NonLoopbackBindAddress);
    }
    validate_match(requested, actual)
}

fn validate_match(requested: SocketAddr, actual: SocketAddr) -> Result<(), ConfigError> {
    let mut expected = requested;
    if expected.ip().is_loopback() && expected.port() == 0 {
        expected.set_port(actual.port());
    }
    if expected != actual || actual.port() == 0 {
        return Err(ConfigError::InvalidSecurity);
    }
    Ok(())
}

fn validate_policy_endpoint(
    requested: SocketAddr,
    actual: std::io::Result<SocketAddr>,
    verify: impl FnOnce(SocketAddr) -> Result<(), ConfigError>,
) -> Result<SocketAddr, ConfigError> {
    let actual = actual.map_err(|_| ConfigError::InvalidSecurity)?;
    validate_match(requested, actual)?;
    verify(actual)?;
    Ok(actual)
}

/// Loopback accept loop with the accept timestamp captured before task scheduling.
pub async fn run_with_accept_time<F, Fut>(
    listener: TcpListener,
    config: ServerConfig,
    shutdown: watch::Receiver<bool>,
    handler: F,
) -> Result<(), FerriteError>
where
    F: Fn(TcpStream, SocketAddr, Instant) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    config.validate()?;
    let local_addr = listener.local_addr()?;
    validate_actual(config.bind_addr, local_addr)?;
    accept_loop(listener, config, shutdown, local_addr, handler).await
}

async fn accept_loop<F, Fut>(
    listener: TcpListener,
    config: ServerConfig,
    mut shutdown: watch::Receiver<bool>,
    local_addr: SocketAddr,
    handler: F,
) -> Result<(), FerriteError>
where
    F: Fn(TcpStream, SocketAddr, Instant) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let semaphore = Arc::new(Semaphore::new(config.max_connections));
    let handler = Arc::new(handler);
    let mut connections = JoinSet::new();

    #[cfg(all(test, target_os = "linux", target_env = "gnu"))]
    crate::persistence::owner::tests::crash_listener_ready(local_addr);

    info!(
        address = %local_addr,
        max_connections = config.max_connections,
        storage_shards = config.storage_shards.get(),
        "TCP accept loop started"
    );

    loop {
        if *shutdown.borrow() {
            break;
        }

        // Reap completed tasks and acquire capacity before accepting.
        let permit = tokio::select! {
            biased;

            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }

                continue;
            }

            completed = connections.join_next(), if !connections.is_empty() => {
                if let Some(Err(join_error)) = completed {
                    warn!(panicked = join_error.is_panic(), "connection task failed");
                }

                continue;
            }

            permit = Arc::clone(&semaphore).acquire_owned() => {
                match permit {
                    Ok(permit) => permit,
                    Err(_) => {
                        error!("connection semaphore unexpectedly closed");
                        break;
                    }
                }
            }
        };

        // Remain responsive to shutdown while waiting for a client.
        let accepted = tokio::select! {
            biased;

            changed = shutdown.changed() => {
                drop(permit);

                if changed.is_err() || *shutdown.borrow() {
                    break;
                }

                continue;
            }

            result = listener.accept() => result,
        };

        match accepted {
            Ok((stream, peer_addr)) => {
                let accepted_at = Instant::now();
                if !stream
                    .local_addr()
                    .is_ok_and(|address| address == local_addr)
                {
                    warn!("accepted socket endpoint mismatch; closing connection");
                    continue;
                }
                if let Err(error) = stream.set_nodelay(true) {
                    warn!(%peer_addr, %error, "failed to enable TCP_NODELAY; closing connection");
                    continue;
                }
                debug!(%peer_addr, "accepted TCP connection");

                let handler = Arc::clone(&handler);

                connections.spawn(async move {
                    // The permit remains alive for the entire handler lifetime.
                    let _permit = permit;

                    handler(stream, peer_addr, accepted_at).await;

                    debug!(%peer_addr, "connection handler finished");
                });
            }

            Err(accept_error) => {
                // Release connection capacity before backing off.
                drop(permit);

                warn!(%accept_error, "TCP accept failed; retrying");

                tokio::select! {
                    _ = sleep(Duration::from_millis(100)) => {}

                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                }
            }
        }
    }

    drop(listener);
    info!("TCP listener stopping; waiting for active connections");

    // Give active connection handlers the configured grace period.
    let graceful_result = timeout(config.shutdown_grace_period, async {
        while let Some(result) = connections.join_next().await {
            if let Err(join_error) = result {
                warn!(
                    panicked = join_error.is_panic(),
                    "connection task failed during shutdown"
                );
            }
        }
    })
    .await;

    // Cancel remaining connection handlers if the grace period expires.
    if graceful_result.is_err() {
        warn!(
            grace_period_seconds = config.shutdown_grace_period.as_secs_f64(),
            "shutdown grace period expired; aborting remaining connections"
        );

        connections.abort_all();

        // Drain the JoinSet so cancellation is fully observed.
        while let Some(result) = connections.join_next().await {
            if let Err(join_error) = result
                && !join_error.is_cancelled()
            {
                warn!(
                    panicked = join_error.is_panic(),
                    "connection task failed during forced shutdown"
                );
            }
        }
    }

    info!("TCP listener stopped");

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicBool, Ordering};

    use tokio::sync::mpsc;

    fn test_config() -> ServerConfig {
        ServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            ..ServerConfig::default()
        }
    }

    #[tokio::test]
    async fn binds_to_loopback_ephemeral_port() {
        let listener = bind(&test_config()).await.unwrap();
        let address = listener.local_addr().unwrap();

        assert!(address.ip().is_loopback());
        assert_ne!(address.port(), 0);
    }

    #[tokio::test]
    async fn enables_tcp_nodelay_before_handing_socket_to_handler() {
        let config = test_config();
        let listener = bind(&config).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (nodelay_tx, mut nodelay_rx) = mpsc::channel(1);

        let server = run(listener, config, shutdown_rx, move |stream, _peer| {
            let nodelay_tx = nodelay_tx.clone();
            async move {
                nodelay_tx.send(stream.nodelay()).await.unwrap();
            }
        });
        let client = async {
            let _client = TcpStream::connect(address).await.unwrap();
            let nodelay = nodelay_rx.recv().await.unwrap().unwrap();
            shutdown_tx.send(true).unwrap();
            nodelay
        };

        let (result, nodelay) = timeout(Duration::from_secs(3), async {
            tokio::join!(server, client)
        })
        .await
        .expect("listener did not report TCP_NODELAY and shut down");
        result.unwrap();
        assert!(nodelay, "TCP_NODELAY was disabled on the accepted socket");
    }

    #[tokio::test]
    async fn rejects_non_loopback_binding_before_bind() {
        let config = ServerConfig {
            bind_addr: "0.0.0.0:6379".parse().unwrap(),
            ..ServerConfig::default()
        };

        let result = bind(&config).await;

        assert!(matches!(
            result,
            Err(FerriteError::Configuration(
                crate::config::ConfigError::NonLoopbackBindAddress
            ))
        ));
    }

    #[test]
    fn rejects_prebound_non_loopback_listener_with_loopback_config() {
        // Exercise the same validation called before the generic accept loop,
        // without creating a wildcard socket that exposes host interfaces.
        for actual in [
            "0.0.0.0:1234",
            "[::]:1234",
            "10.0.0.1:1234",
            "[fc00::1]:1234",
        ] {
            assert_eq!(
                validate_actual(test_config().bind_addr, actual.parse().unwrap()),
                Err(ConfigError::NonLoopbackBindAddress)
            );
        }
    }

    #[tokio::test]
    async fn rejects_oversized_connection_limit_before_starting() {
        let mut config = test_config();
        let listener = bind(&config).await.unwrap();
        config.max_connections = Semaphore::MAX_PERMITS + 1;
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);

        let result = timeout(
            Duration::from_secs(1),
            run(listener, config, shutdown_rx, |_stream, _peer| async {}),
        )
        .await
        .expect("oversized connection limit entered the accept loop");

        assert!(matches!(
            result,
            Err(FerriteError::Configuration(
                ConfigError::MaxConnectionsExceedsSemaphoreLimit
            ))
        ));
    }

    #[tokio::test]
    async fn stops_accepting_when_shutdown_is_signalled() {
        let config = test_config();
        let listener = bind(&config).await.unwrap();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        let server = run(listener, config, shutdown_rx, |_stream, _peer| async {});
        shutdown_tx.send(true).unwrap();

        let result = timeout(Duration::from_secs(1), server)
            .await
            .expect("listener did not stop after shutdown was signalled");

        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn enforces_connection_limit_before_admitting_another_client() {
        let config = ServerConfig {
            max_connections: 1,
            ..test_config()
        };

        let listener = bind(&config).await.unwrap();
        let address = listener.local_addr().unwrap();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (accepted_tx, mut accepted_rx) = mpsc::unbounded_channel();

        let handler_gate = Arc::new(Semaphore::new(0));
        let server_gate = Arc::clone(&handler_gate);

        let mut tasks = JoinSet::new();
        tasks.spawn(run(listener, config, shutdown_rx, move |_stream, _peer| {
            let accepted_tx = accepted_tx.clone();
            let gate = Arc::clone(&server_gate);

            async move {
                accepted_tx.send(()).unwrap();

                let _permit = gate.acquire().await.unwrap();
            }
        }));

        let first_client = timeout(Duration::from_secs(1), TcpStream::connect(address))
            .await
            .expect("first client connect timed out")
            .unwrap();

        timeout(Duration::from_secs(1), accepted_rx.recv())
            .await
            .expect("first connection was not admitted")
            .expect("handler channel closed");

        let second_client = timeout(Duration::from_secs(1), TcpStream::connect(address))
            .await
            .expect("second client connect timed out")
            .unwrap();

        // The second TCP connection may enter the operating system's
        // backlog, but its handler must not be admitted yet.
        assert!(
            timeout(Duration::from_millis(100), accepted_rx.recv())
                .await
                .is_err(),
            "second connection was admitted above the configured limit"
        );

        // Release the first handler and allow the second connection in.
        handler_gate.add_permits(1);

        timeout(Duration::from_secs(1), accepted_rx.recv())
            .await
            .expect("second connection was not admitted after capacity became available")
            .expect("handler channel closed");

        // Release the second handler.
        handler_gate.add_permits(1);

        shutdown_tx.send(true).unwrap();

        timeout(Duration::from_secs(1), tasks.join_next())
            .await
            .expect("server did not shut down")
            .expect("listener task missing")
            .unwrap()
            .unwrap();

        drop(first_client);
        drop(second_client);
    }

    #[tokio::test]
    async fn graceful_shutdown_waits_for_active_connection() {
        let config = ServerConfig {
            shutdown_grace_period: Duration::from_secs(2),
            ..test_config()
        };

        let listener = bind(&config).await.unwrap();
        let address = listener.local_addr().unwrap();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (started_tx, mut started_rx) = mpsc::unbounded_channel();

        let handler_gate = Arc::new(Semaphore::new(0));
        let server_gate = Arc::clone(&handler_gate);

        let mut tasks = JoinSet::new();
        tasks.spawn(run(listener, config, shutdown_rx, move |_stream, _peer| {
            let started_tx = started_tx.clone();
            let gate = Arc::clone(&server_gate);

            async move {
                started_tx.send(()).unwrap();

                let _permit = gate.acquire().await.unwrap();
            }
        }));

        let _client = timeout(Duration::from_secs(1), TcpStream::connect(address))
            .await
            .expect("client connect timed out")
            .unwrap();

        timeout(Duration::from_secs(1), started_rx.recv())
            .await
            .expect("connection handler did not start")
            .expect("handler channel closed");

        shutdown_tx.send(true).unwrap();

        // The server must remain alive while the handler is active.
        assert!(
            timeout(Duration::from_millis(100), tasks.join_next())
                .await
                .is_err(),
            "server exited before the active handler finished"
        );

        // Allow the active handler to finish within the grace period.
        handler_gate.add_permits(1);

        timeout(Duration::from_secs(1), tasks.join_next())
            .await
            .expect("server did not finish after the handler completed")
            .expect("listener task missing")
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn closes_listening_socket_while_active_handler_drains() {
        let config = test_config();
        let listener = bind(&config).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (started_tx, mut started_rx) = mpsc::channel(1);
        let handler_gate = Arc::new(Semaphore::new(0));
        let server_gate = Arc::clone(&handler_gate);

        let server = run(listener, config, shutdown_rx, move |stream, _peer| {
            let started_tx = started_tx.clone();
            let gate = Arc::clone(&server_gate);
            async move {
                started_tx.send(()).await.unwrap();
                let _permit = gate.acquire().await.unwrap();
                drop(stream);
            }
        });
        tokio::pin!(server);

        let _client = timeout(Duration::from_secs(1), TcpStream::connect(address))
            .await
            .expect("client connect timed out")
            .unwrap();

        tokio::select! {
            result = &mut server => panic!("server exited before shutdown: {result:?}"),
            started = timeout(Duration::from_secs(1), started_rx.recv()) => {
                assert_eq!(started.expect("connection handler did not start"), Some(()));
            }
        }

        shutdown_tx.send(true).unwrap();

        // Poll the server before the connect attempt so it observes shutdown
        // while the handler is still waiting on its gate.
        tokio::select! {
            biased;

            result = &mut server => panic!("server exited before the handler drained: {result:?}"),
            connection = timeout(Duration::from_secs(1), TcpStream::connect(address)) => {
                let error = connection
                    .expect("connection attempt timed out")
                    .expect_err("listening socket remained open during drain");
                assert_eq!(error.kind(), std::io::ErrorKind::ConnectionRefused);
            }
        }

        handler_gate.add_permits(1);
        timeout(Duration::from_secs(1), server)
            .await
            .expect("server did not finish after the handler completed")
            .unwrap();
    }

    #[tokio::test]
    async fn shutdown_is_responsive_when_all_connection_permits_are_held() {
        let config = ServerConfig {
            max_connections: 1,
            shutdown_grace_period: Duration::from_millis(100),
            ..test_config()
        };
        let listener = bind(&config).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (started_tx, mut started_rx) = mpsc::channel(1);

        let mut tasks = JoinSet::new();
        tasks.spawn(run(listener, config, shutdown_rx, move |stream, _peer| {
            let started_tx = started_tx.clone();
            async move {
                started_tx.send(()).await.unwrap();
                std::future::pending::<()>().await;
                drop(stream);
            }
        }));

        let _client = timeout(Duration::from_secs(1), TcpStream::connect(address))
            .await
            .expect("client connect timed out")
            .unwrap();
        assert_eq!(
            timeout(Duration::from_secs(1), started_rx.recv())
                .await
                .expect("connection handler did not start"),
            Some(())
        );

        shutdown_tx.send(true).unwrap();
        timeout(Duration::from_secs(2), tasks.join_next())
            .await
            .expect("shutdown stalled while waiting for a connection permit")
            .expect("listener task missing")
            .unwrap()
            .unwrap();
    }

    struct DropSignal(Arc<AtomicBool>);

    impl Drop for DropSignal {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn forced_shutdown_cancels_handler_after_grace_period() {
        let config = ServerConfig {
            shutdown_grace_period: Duration::from_millis(100),
            ..test_config()
        };

        let listener = bind(&config).await.unwrap();
        let address = listener.local_addr().unwrap();

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (started_tx, mut started_rx) = mpsc::unbounded_channel();

        let handler_dropped = Arc::new(AtomicBool::new(false));
        let server_dropped = Arc::clone(&handler_dropped);

        let mut tasks = JoinSet::new();
        tasks.spawn(run(listener, config, shutdown_rx, move |_stream, _peer| {
            let started_tx = started_tx.clone();
            let dropped = Arc::clone(&server_dropped);

            async move {
                let _drop_signal = DropSignal(dropped);

                started_tx.send(()).unwrap();

                std::future::pending::<()>().await;
            }
        }));

        let _client = timeout(Duration::from_secs(1), TcpStream::connect(address))
            .await
            .expect("client connect timed out")
            .unwrap();

        timeout(Duration::from_secs(1), started_rx.recv())
            .await
            .expect("connection handler did not start")
            .expect("handler channel closed");

        shutdown_tx.send(true).unwrap();

        timeout(Duration::from_secs(2), tasks.join_next())
            .await
            .expect("forced shutdown did not finish")
            .expect("listener task missing")
            .unwrap()
            .unwrap();

        assert!(
            handler_dropped.load(Ordering::SeqCst),
            "active connection handler was not cancelled"
        );
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn external_actual_endpoint_requires_fixed_port_and_literal_family_ip_scope() {
        for (requested, actual, allowed) in [
            ("10.1.2.3:6379", "10.1.2.3:6379", true),
            ("10.1.2.3:6379", "10.1.2.4:6379", false),
            ("10.1.2.3:6379", "10.1.2.3:6380", false),
            ("10.1.2.3:0", "10.1.2.3:6379", false),
            ("[fc00::1]:6379", "[fc00::1]:6379", true),
            ("[fc00::1]:6379", "[fc00::1%1]:6379", false),
            ("[fc00::1]:6379", "10.1.2.3:6379", false),
            ("10.1.2.3:6379", "[::ffff:10.1.2.3]:6379", false),
        ] {
            let requested = requested.parse().unwrap();
            let actual = actual.parse().unwrap();
            assert_eq!(
                validate_policy_endpoint(requested, Ok(actual), |_| Ok(())).is_ok(),
                allowed
            );
            assert!(
                validate_policy_endpoint(requested, Ok(actual), |actual| {
                    SecurityPolicy::synthetic().validate_endpoint(actual)
                })
                .is_err()
            );
        }
        let requested = "10.1.2.3:6379".parse().unwrap();
        assert_eq!(
            validate_policy_endpoint(
                requested,
                Err(std::io::Error::other("fixture")),
                |_| panic!("lookup failed")
            ),
            Err(ConfigError::InvalidSecurity)
        );
        assert_eq!(
            validate_policy_endpoint(requested, Ok(requested), |_| Err(
                ConfigError::InvalidSecurity
            )),
            Err(ConfigError::InvalidSecurity)
        );
    }

    #[tokio::test]
    async fn memory_rejects_post_bind_and_accept_entry_mismatch() {
        let config = ServerConfig::default();
        let store = Arc::new(Store::new(config.storage_limits).unwrap());
        let (_stop, shutdown) = watch::channel(false);
        for at_entry in [false, true] {
            let result = async {
                BoundListener::mismatched_loopback(
                    config.clone(),
                    SecurityPolicy::synthetic(),
                    at_entry,
                )
                .await?
                .run_memory(store.clone(), shutdown.clone())
                .await
            };
            assert!(matches!(
                timeout(Duration::from_secs(1), result).await.unwrap(),
                Err(FerriteError::Configuration(ConfigError::InvalidSecurity))
            ));
        }
    }

    #[test]
    fn actual_endpoint_matches_only_requested_loopback_family_ip_scope_and_port() {
        for (requested, actual, allowed) in [
            ("127.0.0.1:0", "127.0.0.1:1234", true),
            ("127.2.3.4:42", "127.2.3.4:42", true),
            ("127.0.0.1:42", "127.0.0.1:43", false),
            ("127.0.0.1:0", "127.0.0.2:42", false),
            ("127.0.0.1:0", "[::1]:42", false),
            ("[::1]:0", "[::1]:42", true),
            ("[::1%1]:42", "[::1]:42", false),
            ("[::1]:0", "[::ffff:127.0.0.1]:42", false),
            ("127.0.0.1:0", "0.0.0.0:42", false),
            ("127.0.0.1:0", "127.0.0.1:0", false),
        ] {
            assert_eq!(
                validate_actual(requested.parse().unwrap(), actual.parse().unwrap()).is_ok(),
                allowed
            );
        }
        for address in [
            "0.0.0.0:0",
            "10.0.0.1:1",
            "8.8.8.8:1",
            "224.0.0.1:1",
            "255.255.255.255:1",
            "[::]:0",
            "[::ffff:127.0.0.1]:1",
            "[fc00::1]:1",
            "[fe80::1%1]:1",
            "[ff02::1]:1",
        ] {
            assert_eq!(
                ServerConfig::from_bind_override(Some(std::ffi::OsStr::new(address))).unwrap_err(),
                ConfigError::NonLoopbackBindAddress
            );
        }
    }

    #[tokio::test]
    async fn supplied_loopback_listener_with_wrong_port_is_rejected_before_accept() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let actual = listener.local_addr().unwrap();
        let config = ServerConfig {
            bind_addr: SocketAddr::from((
                [127, 0, 0, 1],
                if actual.port() == 42 { 43 } else { 42 },
            )),
            ..ServerConfig::default()
        };
        let (_stop, receiver) = watch::channel(false);
        let result = timeout(
            Duration::from_secs(1),
            run(listener, config, receiver, |_, _| async {
                panic!("mismatched listener dispatched")
            }),
        )
        .await
        .unwrap();
        assert!(matches!(
            result,
            Err(FerriteError::Configuration(ConfigError::InvalidSecurity))
        ));
    }
}
