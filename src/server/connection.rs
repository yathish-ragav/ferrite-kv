use std::sync::Arc;

use bytes::BytesMut;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::yield_now;
use tokio::time::{Instant, sleep, timeout};

use crate::command::{self, Command};
use crate::config::{SecurityPolicy, ServerConfig};
use crate::metrics::{ConnectionLifetime, Field};
use crate::protocol::{Decoder, Encoder, Response};
use Field::*;

use super::authentication::{Gate, Session};
use crate::storage::Store;

const READ_CHUNK_BYTES: usize = 8 * 1024;
const REQUESTS_PER_YIELD: usize = 32;

/// Serve ordered RESP2 commands against the server's shared store.
/// An externally supplied value too large to encode closes the connection on GET.
///
/// The listener should validate the configuration before admitting connections.
/// A true shutdown value or a closed shutdown channel ends the handler,
/// dropping the stream even if a response has only been partially written.
pub async fn handle_connection(
    stream: TcpStream,
    config: ServerConfig,
    store: Arc<Store>,
    shutdown: watch::Receiver<bool>,
) {
    handle_connection_with_policy(
        stream,
        config,
        store,
        shutdown,
        SecurityPolicy::default(),
        Instant::now(),
    )
    .await;
}

/// Serve a loopback connection with the validated startup policy and accept time.
pub async fn handle_connection_with_policy(
    stream: TcpStream,
    config: ServerConfig,
    store: Arc<Store>,
    shutdown: watch::Receiver<bool>,
    policy: SecurityPolicy,
    accepted_at: Instant,
) {
    handle(
        stream,
        &config,
        Database::Memory(&store),
        shutdown,
        &policy,
        accepted_at,
    )
    .await;
}

pub(crate) enum Database<'a> {
    Memory(&'a Store),
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    Persistent(&'a crate::persistence::runtime::Queue),
}

pub(crate) async fn handle(
    stream: TcpStream,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: watch::Receiver<bool>,
    policy: &SecurityPolicy,
    accepted_at: Instant,
) {
    if !loopback_endpoint(stream.local_addr()) {
        return;
    }
    serve_connection(
        stream,
        config,
        database,
        shutdown,
        policy,
        accepted_at,
        None,
    )
    .await;
}

fn loopback_endpoint(local: std::io::Result<std::net::SocketAddr>) -> bool {
    local.is_ok_and(|addr| addr.ip().is_loopback())
}

/// Only the internally bound listener supplies an expected external endpoint.
#[cfg(test)]
pub(super) async fn handle_bound(
    stream: TcpStream,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: watch::Receiver<bool>,
    policy: &SecurityPolicy,
    accepted_at: Instant,
    endpoint: std::net::SocketAddr,
) {
    let lifetime = ConnectionLifetime::new(None);
    handle_bound_observed(
        stream,
        config,
        database,
        shutdown,
        policy,
        accepted_at,
        (endpoint, &lifetime),
    )
    .await;
}

pub(super) async fn handle_bound_observed(
    stream: TcpStream,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: watch::Receiver<bool>,
    policy: &SecurityPolicy,
    accepted_at: Instant,
    observation: (std::net::SocketAddr, &ConnectionLifetime),
) {
    let (endpoint, lifetime) = observation;
    if stopping(&shutdown) {
        lifetime.reason(CloseShutdownTotal);
        drop(stream);
        return;
    }
    if !stream.local_addr().is_ok_and(|actual| actual == endpoint)
        || policy.validate_endpoint_mode(endpoint).is_err()
    {
        lifetime.reason(CloseSetupTotal);
        drop(stream);
        return;
    }
    let reason = serve_connection(
        stream,
        config,
        database,
        shutdown,
        policy,
        accepted_at,
        Some(lifetime),
    )
    .await;
    lifetime.reason(reason);
}

async fn serve_connection(
    stream: TcpStream,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: watch::Receiver<bool>,
    policy: &SecurityPolicy,
    accepted_at: Instant,
    lifetime: Option<&ConnectionLifetime>,
) -> Field {
    // Poll shutdown first on every wake, including a contended store lock.
    // A handed-off persistent turn survives cancellation of this handler.
    let mut signal = shutdown.clone();
    tokio::select! {
        biased;

        _ = signal.wait_for(|stop| *stop) => CloseShutdownTotal,
        reason = serve_observed(stream, config, database, &shutdown, Session::new(policy, accepted_at), lifetime) => reason,
    }
}

fn cutoff(shutdown: &watch::Receiver<bool>, session: &Session<'_>) -> Option<Field> {
    if stopping(shutdown) {
        Some(CloseShutdownTotal)
    } else if session.expired() {
        Some(CloseLoginTimeoutTotal)
    } else {
        None
    }
}

#[cfg(test)]
async fn serve(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: &watch::Receiver<bool>,
    session: Session<'_>,
) {
    let _ = serve_observed(stream, config, database, shutdown, session, None).await;
}

fn stopping(shutdown: &watch::Receiver<bool>) -> bool {
    *shutdown.borrow() || shutdown.has_changed().is_err()
}

async fn serve_observed(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: &watch::Receiver<bool>,
    mut session: Session<'_>,
    lifetime: Option<&ConnectionLifetime>,
) -> Field {
    let metrics = lifetime.and_then(ConnectionLifetime::metrics);
    let aof_enabled = match database {
        Database::Memory(_) => false,
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        Database::Persistent(_) => true,
    };
    let mut max_frame_bytes = session.decoder_limits().max_frame_bytes;
    let mut decoder = Decoder::new(session.decoder_limits()).expect("fixed valid session limits");
    let encoder = Encoder::default();
    let mut input = BytesMut::new();
    let mut output = BytesMut::new();
    let mut read_chunk = [0; READ_CHUNK_BYTES];
    let mut first_byte_at = None;
    let mut last_read_at = Instant::now();
    let mut processed = 0;

    loop {
        // The outer select observes shutdown during I/O and scheduler yields.
        if let Some(reason) = cutoff(shutdown, &session) {
            return reason;
        }

        let (response, terminal, login) = match decoder.decode(&mut input) {
            Ok(Some(request)) => {
                // Reads occur only for an incomplete front frame, so any bytes
                // beyond a completed frame came from the most recent read.
                first_byte_at = (!input.is_empty()).then_some(last_read_at);
                if let Some(m) = metrics {
                    m.inc(FramesDecodedTotal);
                }
                if let Some(reason) = cutoff(shutdown, &session) {
                    return reason;
                }
                match session.classify(request, metrics) {
                    Gate::Local {
                        response,
                        terminal,
                        login,
                    } => (response, terminal, login),
                    Gate::Authorized(request) => {
                        let response = if let Some(response) =
                            command::metadata::reply_observed(&request, aof_enabled, metrics)
                        {
                            response
                        } else {
                            match Command::parse(request) {
                                Ok(_) if stopping(shutdown) => return CloseShutdownTotal,
                                Ok(command) => match database {
                                    Database::Memory(store) => {
                                        if let Some(m) = metrics {
                                            m.inc(OrdinaryStartedTotal);
                                        }
                                        let (response, rejected) =
                                            command::execute_result(command, store).await;
                                        if let Some(m) = metrics {
                                            m.inc(OrdinaryResultsTotal);
                                            if rejected {
                                                m.inc(OrdinaryRejectedTotal);
                                            }
                                        }
                                        response
                                    }
                                    #[cfg(all(target_os = "linux", target_env = "gnu"))]
                                    Database::Persistent(queue) => {
                                        let Some(response) = queue.execute(command).await else {
                                            return if stopping(shutdown) {
                                                CloseShutdownTotal
                                            } else {
                                                CloseOwnerTotal
                                            };
                                        };
                                        response
                                    }
                                },
                                Err(error) => {
                                    if let Some(m) = metrics {
                                        m.inc(CommandErrorsTotal);
                                    }
                                    Response::error(error.message())
                                }
                            }
                        };
                        (response, None, false)
                    }
                }
            }
            Ok(None) if input.len() < max_frame_bytes => {
                let (started_at, limit, close) = match first_byte_at {
                    Some(started_at) => (
                        started_at,
                        config.frame_assembly_timeout,
                        CloseFrameTimeoutTotal,
                    ),
                    None => (Instant::now(), config.idle_timeout, CloseIdleTimeoutTotal),
                };
                let remaining = session.remaining(limit.saturating_sub(started_at.elapsed()));
                if remaining.is_zero() {
                    return cutoff(shutdown, &session).unwrap_or(close);
                }
                let read_limit = (max_frame_bytes - input.len()).min(read_chunk.len());
                let result = timeout(remaining, stream.read(&mut read_chunk[..read_limit])).await;
                last_read_at = Instant::now();
                if let Some(reason) = cutoff(shutdown, &session) {
                    return reason;
                }
                let n = match result {
                    Ok(Ok(0)) => return CloseEofTotal,
                    Ok(Ok(n)) => n,
                    Ok(Err(_)) => return CloseIoErrorTotal,
                    Err(_) => return close,
                };
                if last_read_at.duration_since(started_at) >= limit {
                    return close;
                }
                first_byte_at.get_or_insert(last_read_at);

                if !input.try_reclaim(n) {
                    // The decoder advances BytesMut past each consumed frame.
                    // Reclaim or replace it so that offset and growth cannot
                    // cause the backing allocation to exceed the frame limit.
                    let capacity = (input.len() + n)
                        .next_power_of_two()
                        .max(READ_CHUNK_BYTES)
                        .min(max_frame_bytes);
                    let mut expanded = BytesMut::with_capacity(capacity);
                    expanded.extend_from_slice(&input);
                    input = expanded;
                }
                input.extend_from_slice(&read_chunk[..n]);
                continue;
            }
            Ok(None) | Err(_) => {
                if let Some(m) = metrics {
                    m.inc(ProtocolErrorsTotal);
                }
                (
                    Response::error("ERR protocol error"),
                    Some(CloseProtocolTotal),
                    false,
                )
            }
        };

        if let (Some(reason), Some(lifetime)) = (terminal, lifetime) {
            lifetime.reason(reason);
        }
        if let Some(reason) = cutoff(shutdown, &session) {
            return reason;
        }
        output.clear();
        if encoder.encode(&response, &mut output).is_err() {
            return CloseEncodeTotal;
        }
        drop(response);

        let write_start = Instant::now();
        let write_limit = session.remaining(config.response_write_timeout);
        if write_limit.is_zero() || stopping(shutdown) {
            return cutoff(shutdown, &session).unwrap_or(CloseWriteTimeoutTotal);
        }
        #[cfg(all(test, target_os = "linux", target_env = "gnu"))]
        if let Some(partial) = crate::persistence::owner::tests::crash_response_checkpoint() {
            assert_eq!(output.as_ref(), b"+OK\r\n");
            if partial {
                tokio::time::timeout(write_limit, stream.write_all(&output[..2]))
                    .await
                    .unwrap()
                    .unwrap();
            }
            crate::persistence::owner::tests::crash_pause_response();
        }
        let written = tokio::select! {
            biased;
            _ = sleep(write_limit) => Err(CloseWriteTimeoutTotal),
            result = stream.write_all(&output) => result.map_err(|_| CloseIoErrorTotal),
        };
        let write_end = Instant::now();
        let elapsed = write_end.duration_since(write_start);
        let cutoff = if stopping(shutdown) {
            Some(CloseShutdownTotal)
        } else if session.expired_at(write_end) {
            Some(CloseLoginTimeoutTotal)
        } else {
            None
        };
        // Successful write statistics include terminal replies, even if the
        // shutdown watch was set during the synchronous completion poll.
        if written.is_ok()
            && elapsed < write_limit
            && !session.expired_at(write_end)
            && let Some(m) = metrics
        {
            m.inc(ResponsesWrittenTotal);
            m.duration(ResponseWriteUsTotal, elapsed);
        }
        if let Some(reason) = cutoff {
            return reason;
        }
        if let Err(reason) = written {
            return reason;
        }
        if elapsed >= write_limit {
            return CloseWriteTimeoutTotal;
        }
        if let Some(reason) = terminal {
            return reason;
        }

        if login {
            session.complete_login(metrics);
            // The decoder returned exactly one frame and is reset. Retain
            // buffered suffix bytes and their original first-byte timestamp.
            decoder = Decoder::default();
            max_frame_bytes = session.decoder_limits().max_frame_bytes;
        }

        processed += 1;
        if processed == REQUESTS_PER_YIELD {
            processed = 0;
            yield_now().await;
        }
    }
}

#[cfg(test)]
mod tests;
