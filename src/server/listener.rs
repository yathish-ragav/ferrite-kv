use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};
use tracing::{debug, error, info, warn};

use crate::config::{ConfigError, ServerConfig};
use crate::error::FerriteError;

/// Bind a TCP listener after validating the server configuration.
pub async fn bind(config: &ServerConfig) -> Result<TcpListener, FerriteError> {
    config.validate().map_err(FerriteError::Configuration)?;

    let listener = TcpListener::bind(config.bind_addr).await?;

    info!(address = %listener.local_addr()?, "TCP listener bound");

    Ok(listener)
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
    mut shutdown: watch::Receiver<bool>,
    handler: F,
) -> Result<(), FerriteError>
where
    F: Fn(TcpStream, SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    config.validate().map_err(FerriteError::Configuration)?;

    let local_addr = listener.local_addr()?;
    if !local_addr.ip().is_loopback() {
        return Err(FerriteError::Configuration(
            ConfigError::NonLoopbackBindAddress,
        ));
    }

    let semaphore = Arc::new(Semaphore::new(config.max_connections));
    let handler = Arc::new(handler);
    let mut connections = JoinSet::new();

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
                    warn!(%join_error, "connection task failed");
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
                if let Err(error) = stream.set_nodelay(true) {
                    warn!(%peer_addr, %error, "failed to enable TCP_NODELAY; closing connection");
                    continue;
                }
                debug!(%peer_addr, "accepted TCP connection");

                let handler = Arc::clone(&handler);

                connections.spawn(async move {
                    // The permit remains alive for the entire handler lifetime.
                    let _permit = permit;

                    handler(stream, peer_addr).await;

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
                warn!(%join_error, "connection task failed during shutdown");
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
                    %join_error,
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

    #[tokio::test]
    async fn rejects_prebound_non_loopback_listener_with_loopback_config() {
        let listener = TcpListener::bind("0.0.0.0:0").await.unwrap();
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);

        let result = timeout(
            Duration::from_secs(1),
            run(
                listener,
                test_config(),
                shutdown_rx,
                |_stream, _peer| async {},
            ),
        )
        .await
        .expect("non-loopback listener entered the accept loop");

        assert!(matches!(
            result,
            Err(FerriteError::Configuration(
                ConfigError::NonLoopbackBindAddress
            ))
        ));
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
