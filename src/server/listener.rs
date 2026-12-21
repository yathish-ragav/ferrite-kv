use std::future::Future;
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};
use tracing::{debug, info, warn};

use super::connection::{self, Database};
use crate::config::{ConfigError, SecurityPolicy, ServerConfig};
use crate::error::FerriteError;
use crate::metrics::{ConnectionLifetime, Field, Metrics, Phase};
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
    pub(crate) fn test_endpoint(&self) -> SocketAddr {
        self.endpoint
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
        let result = self
            .run_database(Backend::Memory(store.clone()), shutdown, None::<fn()>)
            .await;
        if result.is_ok() {
            store.reliability_stopped();
        } else {
            store.reliability_failed();
        }
        result
    }

    /// Serve the executable's shared store and notify maintenance on failure.
    pub async fn run_memory_supervised(
        self,
        store: Arc<Store>,
        shutdown: watch::Sender<bool>,
    ) -> Result<(), FerriteError> {
        self.run_database(
            Backend::Memory(store),
            shutdown.subscribe(),
            Some(|| {
                shutdown.send_replace(true);
            }),
        )
        .await?;
        if !*shutdown.borrow() {
            return Err(io::Error::other("memory listener exited without shutdown").into());
        }
        Ok(())
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(crate) async fn run_persistent(
        self,
        queue: Arc<crate::persistence::runtime::Queue>,
    ) -> Result<(), FerriteError> {
        let shutdown = queue.shutdown();
        self.run_database(
            Backend::Persistent(queue.clone()),
            shutdown,
            Some(|| queue.drain()),
        )
        .await?;
        if !*queue.shutdown().borrow() {
            return Err(io::Error::other("persistent listener exited without shutdown").into());
        }
        Ok(())
    }

    async fn run_database(
        self,
        backend: Backend,
        shutdown: watch::Receiver<bool>,
        on_failure: Option<impl FnOnce()>,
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
        let metrics = backend.metrics();
        if let Some(m) = &metrics {
            m.phase(Field::Phase, Phase::Serving);
        }
        info!(address = %endpoint, "TCP listener bound");
        let handler_config = config.clone();
        let handler_shutdown = shutdown.clone();
        accept_loop_observed(
            listener,
            config,
            shutdown,
            endpoint,
            (on_failure, metrics),
            TcpListener::poll_accept,
            move |stream, _, accepted_at, lifetime| {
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
                    connection::handle_bound_observed(
                        stream,
                        &config,
                        database,
                        shutdown,
                        &policy,
                        accepted_at,
                        (endpoint, &lifetime),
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

impl Backend {
    fn metrics(&self) -> Option<Arc<Metrics>> {
        match self {
            Self::Memory(store) => store.metrics.clone(),
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            Self::Persistent(queue) => queue.metrics.clone(),
        }
    }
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
    accept_loop(
        listener,
        config,
        shutdown,
        local_addr,
        None::<fn()>,
        TcpListener::poll_accept,
        handler,
    )
    .await
}

// The accepted socket is registered with Tokio after Mio's accept syscall.
// A registration failure is also returned by TcpListener::poll_accept.
#[derive(Debug, PartialEq, Eq)]
enum AcceptFailure {
    Transient,
    Permanent,
    Unclassified,
}

fn classify_accept(error: &io::Error) -> AcceptFailure {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    if let Some(raw) = error.raw_os_error() {
        use nix::errno::Errno::*;
        match nix::errno::Errno::from_raw(raw) {
            EBADF | ENOTSOCK | EINVAL => return AcceptFailure::Permanent,
            EINTR | EAGAIN | ECONNABORTED | EMFILE | ENFILE | ENOBUFS | ENOMEM | ENETDOWN
            | EPROTO | ENOPROTOOPT | EHOSTDOWN | ENONET | EHOSTUNREACH | EOPNOTSUPP
            | ENETUNREACH | EPERM => return AcceptFailure::Transient,
            _ => {}
        }
    }
    #[cfg(windows)]
    if let Some(raw) = error.raw_os_error() {
        match raw {
            10009 | 10022 | 10038 | 10045 => return AcceptFailure::Permanent,
            10024 | 10055 => return AcceptFailure::Transient,
            _ => {}
        }
    }
    match error.kind() {
        // The listener and registration supply their own accept arguments.
        ErrorKind::InvalidInput => AcceptFailure::Permanent,
        ErrorKind::Interrupted
        | ErrorKind::WouldBlock
        | ErrorKind::ConnectionAborted
        | ErrorKind::ConnectionReset
        | ErrorKind::OutOfMemory
        | ErrorKind::NetworkDown
        | ErrorKind::NetworkUnreachable
        | ErrorKind::HostUnreachable
        | ErrorKind::TimedOut => AcceptFailure::Transient,
        _ => AcceptFailure::Unclassified,
    }
}

#[derive(Default)]
struct AcceptErrors {
    unclassified: usize,
    last_warning: Option<Instant>,
}

impl AcceptErrors {
    fn retry(&mut self, error: &io::Error) -> bool {
        match classify_accept(error) {
            AcceptFailure::Permanent => return false,
            AcceptFailure::Transient => {}
            AcceptFailure::Unclassified => {
                self.unclassified += 1;
                if self.unclassified == 10 {
                    return false;
                }
            }
        }
        let now = Instant::now();
        if self
            .last_warning
            .is_none_or(|previous| now.duration_since(previous) >= Duration::from_secs(1))
        {
            warn!(%error, "TCP accept failed; retrying");
            self.last_warning = Some(now);
        }
        true
    }
}

fn check_join(
    completed: Option<Result<(), tokio::task::JoinError>>,
    metrics: Option<&Metrics>,
) -> io::Result<()> {
    if let (Some(Err(error)), Some(m)) = (&completed, metrics)
        && error.is_panic()
    {
        m.inc(Field::HandlerPanicsTotal);
    }
    match completed {
        Some(Ok(())) => Ok(()),
        _ => Err(io::Error::other("connection task failed unexpectedly")),
    }
}

pub(crate) async fn accept_loop<F, Fut>(
    listener: TcpListener,
    config: ServerConfig,
    shutdown: watch::Receiver<bool>,
    local_addr: SocketAddr,
    on_failure: Option<impl FnOnce()>,
    accept: impl FnMut(
        &TcpListener,
        &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<(TcpStream, SocketAddr)>>,
    handler: F,
) -> Result<(), FerriteError>
where
    F: Fn(TcpStream, SocketAddr, Instant) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    accept_loop_observed(
        listener,
        config,
        shutdown,
        local_addr,
        (on_failure, None),
        accept,
        move |stream, peer, time, _| handler(stream, peer, time),
    )
    .await
}

async fn accept_loop_observed<F, Fut>(
    listener: TcpListener,
    config: ServerConfig,
    mut shutdown: watch::Receiver<bool>,
    local_addr: SocketAddr,
    observation: (Option<impl FnOnce()>, Option<Arc<Metrics>>),
    mut accept: impl FnMut(
        &TcpListener,
        &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<(TcpStream, SocketAddr)>>,
    handler: F,
) -> Result<(), FerriteError>
where
    F: Fn(TcpStream, SocketAddr, Instant, ConnectionLifetime) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (on_failure, metrics) = observation;
    let semaphore = Arc::new(Semaphore::new(config.max_connections));
    let handler = Arc::new(handler);
    let mut connections = JoinSet::new();
    let mut accept_errors = AcceptErrors::default();

    if *shutdown.borrow() || shutdown.has_changed().is_err() {
        return Ok(());
    }
    #[cfg(all(test, target_os = "linux", target_env = "gnu"))]
    crate::persistence::owner::tests::crash_listener_ready(local_addr);

    info!(
        address = %local_addr,
        max_connections = config.max_connections,
        storage_shards = config.storage_shards.get(),
        "TCP accept loop started"
    );

    let mut result = 'admission: loop {
        if *shutdown.borrow() || shutdown.has_changed().is_err() {
            break Ok(());
        }

        // Count a capacity wait once when this admission's acquire first
        // returns Pending. Join and shutdown retain their original priority.
        let acquire = Arc::clone(&semaphore).acquire_owned();
        tokio::pin!(acquire);
        let mut waited = false;
        let permit = tokio::select! {
            biased;

            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break Ok(());
                }

                continue;
            }

            completed = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = check_join(completed, metrics.as_deref()) {
                    break Err(error);
                }

                continue;
            }

            permit = std::future::poll_fn(|cx| {
                let polled = acquire.as_mut().poll(cx);
                if polled.is_pending() && !waited {
                    waited = true;
                    if let Some(m) = &metrics { m.inc(Field::ConnectionLimitWaitsTotal); }
                }
                polled
            }) => {
                match permit {
                    Ok(permit) => permit,
                    Err(_) => {
                        break Err(io::Error::other("connection semaphore unexpectedly closed"));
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
                    break Ok(());
                }

                continue;
            }

            completed = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = check_join(completed, metrics.as_deref()) {
                    break Err(error);
                }
                continue;
            }

            result = std::future::poll_fn(|cx| accept(&listener, cx)) => result,
        };

        match accepted {
            Ok((stream, peer_addr)) => {
                let lifetime = ConnectionLifetime::new(metrics.clone());
                accept_errors.unclassified = 0;
                if *shutdown.borrow() || shutdown.has_changed().is_err() {
                    lifetime.reason(Field::CloseShutdownTotal);
                    drop(stream);
                    break Ok(());
                }
                let accepted_at = Instant::now();
                if !stream
                    .local_addr()
                    .is_ok_and(|address| address == local_addr)
                {
                    lifetime.reason(Field::CloseSetupTotal);
                    warn!("accepted socket endpoint mismatch; closing connection");
                    drop(stream);
                    continue;
                }
                if let Err(error) = stream.set_nodelay(true) {
                    lifetime.reason(Field::CloseSetupTotal);
                    warn!(%peer_addr, %error, "failed to enable TCP_NODELAY; closing connection");
                    drop(stream);
                    continue;
                }
                debug!(%peer_addr, "accepted TCP connection");

                let handler = Arc::clone(&handler);

                connections.spawn(async move {
                    // The permit remains alive for the entire handler lifetime.
                    let _permit = permit;

                    handler(stream, peer_addr, accepted_at, lifetime).await;

                    debug!(%peer_addr, "connection handler finished");
                });
            }

            Err(accept_error) => {
                if let Some(m) = &metrics {
                    m.inc(Field::AcceptErrorsTotal);
                }
                // Release connection capacity before backing off.
                drop(permit);

                if !accept_errors.retry(&accept_error) {
                    break Err(accept_error);
                }
                let delay = sleep(Duration::from_millis(100));
                tokio::pin!(delay);
                loop {
                    tokio::select! {
                        biased;
                        changed = shutdown.changed() => {
                            if changed.is_err() || *shutdown.borrow() {
                                break 'admission Ok(());
                            }
                        }
                        completed = connections.join_next(), if !connections.is_empty() => {
                            if let Err(error) = check_join(completed, metrics.as_deref()) {
                                break 'admission Err(error);
                            }
                        }
                        () = &mut delay => break,
                    }
                }
            }
        }
    };

    if let Some(m) = &metrics {
        m.phase(
            Field::Phase,
            if result.is_ok() {
                Phase::Draining
            } else {
                Phase::Failed
            },
        );
    }
    drop(listener);

    // Stop active sessions before joining them. A persistent service failure
    // cuts off insertion while preserving the healthy owner's obligations.
    if result.is_err() {
        if let Some(stop) = on_failure {
            stop();
        } else {
            connections.abort_all();
            while let Some(completed) = connections.join_next().await {
                let _ = check_join(Some(completed), metrics.as_deref());
            }
            return result.map_err(Into::into);
        }
    }

    info!("TCP listener stopping; waiting for active connections");
    // Give active connection handlers the configured grace period.
    let graceful_result = timeout(config.shutdown_grace_period, async {
        while let Some(completed) = connections.join_next().await {
            if let Err(error) = check_join(Some(completed), metrics.as_deref())
                && result.is_ok()
            {
                result = Err(error);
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
        while let Some(completed) = connections.join_next().await {
            if let Err(join_error) = completed {
                if join_error.is_panic()
                    && let Some(m) = &metrics
                {
                    m.inc(Field::HandlerPanicsTotal);
                }
                if !join_error.is_cancelled() && result.is_ok() {
                    result = Err(io::Error::other(
                        "connection task failed during forced shutdown",
                    ));
                }
            }
        }
    }

    if result.is_err()
        && let Some(m) = &metrics
    {
        m.phase(Field::Phase, Phase::Failed);
    }
    info!("TCP listener stopped");

    result.map_err(Into::into)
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

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn linux_accept_error_classification_matches_accept4_and_registration() {
        use nix::errno::Errno::*;
        for errno in [EBADF, ENOTSOCK, EINVAL] {
            assert_eq!(
                classify_accept(&io::Error::from_raw_os_error(errno as i32)),
                AcceptFailure::Permanent
            );
        }
        for errno in [
            EINTR,
            EAGAIN,
            ECONNABORTED,
            EMFILE,
            ENFILE,
            ENOBUFS,
            ENOMEM,
            ENETDOWN,
            EPROTO,
            ENOPROTOOPT,
            EHOSTDOWN,
            ENONET,
            EHOSTUNREACH,
            EOPNOTSUPP,
            ENETUNREACH,
            EPERM,
        ] {
            assert_eq!(
                classify_accept(&io::Error::from_raw_os_error(errno as i32)),
                AcceptFailure::Transient
            );
        }
        assert_eq!(
            classify_accept(&io::Error::other("unknown")),
            AcceptFailure::Unclassified
        );
    }

    #[tokio::test(start_paused = true)]
    async fn accept_error_budget_backs_off_and_resets_after_real_accept() {
        use std::task::Poll;
        let config = test_config();
        let listener = bind(&config).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, shutdown) = watch::channel(false);
        // Queue one real stream before injecting the two failure sequences.
        let _client = TcpStream::connect(address).await.unwrap();
        let mut phase = 0;
        let mut failures = 0;
        let start = Instant::now();
        let result = accept_loop(
            listener,
            config,
            shutdown,
            address,
            Some(|| {
                stop.send_replace(true);
            }),
            |listener, cx| {
                if phase == 0 && failures == 9 {
                    let result = listener.poll_accept(cx);
                    if let Poll::Ready(Ok(_)) = &result {
                        phase = 1;
                        failures = 0;
                    }
                    return result;
                }
                failures += 1;
                Poll::Ready(Err(io::Error::other("injected accept error")))
            },
            |_, _, _| async {},
        )
        .await;
        assert!(result.is_err());
        assert!(*stop.borrow());
        assert_eq!(phase, 1);
        assert_eq!(failures, 10);
        assert_eq!(Instant::now() - start, Duration::from_millis(1800));
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[tokio::test(start_paused = true)]
    async fn invalid_listener_is_immediately_fatal_after_transient_pressure() {
        use std::task::Poll;
        let config = test_config();
        let listener = bind(&config).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, shutdown) = watch::channel(false);
        let mut calls = 0;
        let start = Instant::now();
        let result = accept_loop(
            listener,
            config,
            shutdown,
            address,
            Some(|| {
                stop.send_replace(true);
            }),
            |_, _| {
                calls += 1;
                let error = if calls <= 12 {
                    nix::errno::Errno::EMFILE
                } else {
                    nix::errno::Errno::EBADF
                };
                Poll::Ready(Err(io::Error::from_raw_os_error(error as i32)))
            },
            |_, _, _| async {
                panic!("no connection should be admitted");
            },
        )
        .await;
        assert!(
            matches!(result, Err(FerriteError::Io(error)) if error.raw_os_error() == Some(nix::errno::Errno::EBADF as i32))
        );
        assert!(*stop.borrow());
        assert_eq!(calls, 13);
        assert_eq!(Instant::now() - start, Duration::from_millis(1200));
    }

    #[tokio::test]
    async fn handler_panic_is_observed_while_accept_waits_and_stops_other_sessions() {
        let config = ServerConfig {
            max_connections: 3,
            ..test_config()
        };
        let listener = bind(&config).await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, shutdown) = watch::channel(false);
        let session_shutdown = shutdown.clone();
        let (started, mut entered) = mpsc::channel(2);
        let (waiting, accept_waiting) = tokio::sync::oneshot::channel();
        let mut waiting = Some(waiting);
        let gate = Arc::new(Semaphore::new(0));
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let handler_gate = gate.clone();
        let handler_count = count.clone();
        let mut accept_count = 0;
        let server = accept_loop(
            listener,
            config,
            shutdown,
            address,
            Some(|| {
                stop.send_replace(true);
            }),
            |listener, cx| {
                let result = listener.poll_accept(cx);
                if result.is_ready() {
                    accept_count += 1;
                } else if accept_count == 2
                    && let Some(waiting) = waiting.take()
                {
                    waiting.send(()).unwrap();
                }
                result
            },
            move |stream, _, _| {
                let first = handler_count.fetch_add(1, Ordering::Relaxed) == 0;
                let started = started.clone();
                let gate = handler_gate.clone();
                let mut shutdown = session_shutdown.clone();
                async move {
                    started.send(first).await.unwrap();
                    if first {
                        let _permit = gate.acquire().await.unwrap();
                        panic!("injected shared handler panic");
                    }
                    shutdown.wait_for(|stop| *stop).await.unwrap();
                    drop(stream);
                }
            },
        );
        let client = async {
            let first = TcpStream::connect(address).await.unwrap();
            assert_eq!(entered.recv().await, Some(true));
            let mut second = TcpStream::connect(address).await.unwrap();
            assert_eq!(entered.recv().await, Some(false));
            accept_waiting.await.unwrap();
            gate.add_permits(1);
            let mut byte = [0];
            use tokio::io::AsyncReadExt;
            assert_eq!(second.read(&mut byte).await.unwrap(), 0);
            drop(first);
        };
        let (result, ()) = timeout(Duration::from_secs(3), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        assert!(matches!(result, Err(FerriteError::Io(_))));
        assert!(*stop.borrow());
        assert_eq!(count.load(Ordering::Relaxed), 2);
        assert!(TcpStream::connect(address).await.is_err());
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

#[cfg(test)]
mod reliability_tests;
