use std::sync::Arc;

use bytes::BytesMut;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::yield_now;
use tokio::time::{Instant, sleep, timeout};

use crate::command::{self, Command};
use crate::config::{SecurityPolicy, ServerConfig};
use crate::protocol::{Decoder, Encoder, Response};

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
    serve_connection(stream, config, database, shutdown, policy, accepted_at).await;
}

fn loopback_endpoint(local: std::io::Result<std::net::SocketAddr>) -> bool {
    local.is_ok_and(|addr| addr.ip().is_loopback())
}

/// Only the internally bound listener supplies an expected external endpoint.
pub(super) async fn handle_bound(
    stream: TcpStream,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: watch::Receiver<bool>,
    policy: &SecurityPolicy,
    accepted_at: Instant,
    endpoint: std::net::SocketAddr,
) {
    if !stream.local_addr().is_ok_and(|actual| actual == endpoint)
        || policy.validate_endpoint_mode(endpoint).is_err()
    {
        return;
    }
    serve_connection(stream, config, database, shutdown, policy, accepted_at).await;
}

async fn serve_connection(
    stream: TcpStream,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: watch::Receiver<bool>,
    policy: &SecurityPolicy,
    accepted_at: Instant,
) {
    // Poll shutdown first on every wake, including a contended store lock.
    // A handed-off persistent turn survives cancellation of this handler.
    let mut signal = shutdown.clone();
    tokio::select! {
        biased;

        _ = signal.wait_for(|stop| *stop) => {}
        _ = serve(stream, config, database, &shutdown, Session::new(policy, accepted_at)) => {}
    }
}

fn stopping(shutdown: &watch::Receiver<bool>) -> bool {
    *shutdown.borrow() || shutdown.has_changed().is_err()
}

async fn serve(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: &watch::Receiver<bool>,
    mut session: Session<'_>,
) {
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
        if stopping(shutdown) || session.expired() {
            return;
        }

        let (response, terminal, login) = match decoder.decode(&mut input) {
            Ok(Some(request)) => {
                // Reads occur only for an incomplete front frame, so any bytes
                // beyond a completed frame came from the most recent read.
                first_byte_at = (!input.is_empty()).then_some(last_read_at);
                if stopping(shutdown) || session.expired() {
                    return;
                }
                match session.classify(request) {
                    Gate::Local {
                        response,
                        terminal,
                        login,
                    } => (response, terminal, login),
                    Gate::Authorized(request) => {
                        let response = if let Some(response) =
                            command::metadata::reply(&request, aof_enabled)
                        {
                            response
                        } else {
                            match Command::parse(request) {
                                Ok(_) if stopping(shutdown) => return,
                                Ok(command) => match database {
                                    Database::Memory(store) => {
                                        command::execute(command, store).await
                                    }
                                    #[cfg(all(target_os = "linux", target_env = "gnu"))]
                                    Database::Persistent(queue) => {
                                        let Some(response) = queue.execute(command).await else {
                                            return;
                                        };
                                        response
                                    }
                                },
                                Err(error) => Response::error(error.message()),
                            }
                        };
                        (response, false, false)
                    }
                }
            }
            Ok(None) if input.len() < max_frame_bytes => {
                let (started_at, limit) = match first_byte_at {
                    Some(started_at) => (started_at, config.frame_assembly_timeout),
                    None => (Instant::now(), config.idle_timeout),
                };
                let remaining = session.remaining(limit.saturating_sub(started_at.elapsed()));
                if remaining.is_zero() {
                    return;
                }

                let read_limit = (max_frame_bytes - input.len()).min(read_chunk.len());
                let Ok(Ok(n)) =
                    timeout(remaining, stream.read(&mut read_chunk[..read_limit])).await
                else {
                    return;
                };
                last_read_at = Instant::now();
                if n == 0 || last_read_at.duration_since(started_at) >= limit || session.expired() {
                    return;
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
            Ok(None) | Err(_) => (Response::error("ERR protocol error"), true, false),
        };

        if stopping(shutdown) || session.expired() {
            return;
        }
        output.clear();
        if encoder.encode(&response, &mut output).is_err() {
            return;
        }
        drop(response);

        let write_start = Instant::now();
        let write_limit = session.remaining(config.response_write_timeout);
        if write_limit.is_zero() || stopping(shutdown) {
            return;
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

            _ = sleep(write_limit) => false,
            result = stream.write_all(&output) => result.is_ok(),
        };
        if !written
            || terminal
            || stopping(shutdown)
            || session.expired()
            || write_start.elapsed() >= write_limit
        {
            return;
        }

        if login {
            session.complete_login();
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
