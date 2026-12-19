use std::sync::Arc;

use bytes::BytesMut;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::yield_now;
use tokio::time::{Instant, sleep, timeout};

use crate::command::{self, Command};
use crate::config::ServerConfig;
use crate::protocol::{Decoder, DecoderLimits, Encoder, Response};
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
    handle(stream, &config, Database::Memory(&store), shutdown).await;
}

pub(super) enum Database<'a> {
    Memory(&'a Store),
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    Persistent(&'a crate::persistence::runtime::Queue),
}

pub(super) async fn handle(
    stream: TcpStream,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: watch::Receiver<bool>,
) {
    // Poll shutdown first on every wake, including a contended store lock.
    // A handed-off persistent turn survives cancellation of this handler.
    let mut signal = shutdown.clone();
    tokio::select! {
        biased;

        _ = signal.wait_for(|stop| *stop) => {}
        _ = serve(stream, config, database, &shutdown) => {}
    }
}

fn stopping(shutdown: &watch::Receiver<bool>) -> bool {
    *shutdown.borrow() || shutdown.has_changed().is_err()
}

async fn serve(
    mut stream: TcpStream,
    config: &ServerConfig,
    database: Database<'_>,
    shutdown: &watch::Receiver<bool>,
) {
    let mut decoder = Decoder::default();
    let max_frame_bytes = DecoderLimits::default().max_frame_bytes;
    let encoder = Encoder::default();
    let mut input = BytesMut::new();
    let mut output = BytesMut::new();
    let mut read_chunk = [0; READ_CHUNK_BYTES];
    let mut first_byte_at = None;
    let mut last_read_at = Instant::now();
    let mut processed = 0;

    loop {
        // The outer select observes shutdown during I/O and scheduler yields.
        if stopping(shutdown) {
            return;
        }

        let (response, terminal) = match decoder.decode(&mut input) {
            Ok(Some(request)) => {
                // Reads occur only for an incomplete front frame, so any bytes
                // beyond a completed frame came from the most recent read.
                first_byte_at = (!input.is_empty()).then_some(last_read_at);
                let response = match Command::parse(request) {
                    // Shutdown may have arrived during a large decode.
                    Ok(_) if stopping(shutdown) => return,
                    Ok(command) => match database {
                        Database::Memory(store) => command::execute(command, store).await,
                        #[cfg(all(target_os = "linux", target_env = "gnu"))]
                        Database::Persistent(queue) => {
                            let Some(response) = queue.execute(command).await else {
                                return;
                            };
                            response
                        }
                    },
                    Err(error) => Response::error(error.message()),
                };
                (response, false)
            }
            Ok(None) if input.len() < max_frame_bytes => {
                let (started_at, limit) = match first_byte_at {
                    Some(started_at) => (started_at, config.frame_assembly_timeout),
                    None => (Instant::now(), config.idle_timeout),
                };
                let remaining = limit.saturating_sub(started_at.elapsed());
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
                if n == 0 || last_read_at.duration_since(started_at) >= limit {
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
            Ok(None) | Err(_) => (Response::error("ERR protocol error"), true),
        };

        if stopping(shutdown) {
            return;
        }
        output.clear();
        if encoder.encode(&response, &mut output).is_err() {
            return;
        }
        drop(response);

        let written = tokio::select! {
            biased;

            _ = sleep(config.response_write_timeout) => false,
            result = stream.write_all(&output) => result.is_ok(),
        };
        if !written || terminal {
            return;
        }

        processed += 1;
        if processed == REQUESTS_PER_YIELD {
            processed = 0;
            yield_now().await;
        }
    }
}
