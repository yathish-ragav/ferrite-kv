use crate::protocol::Response;
use crate::storage::{ExpireError, StorageError, Store, Ttl};

use super::{Command, CommandError};

#[cfg(test)]
mod tests;

const COUNT_OUT_OF_RANGE: &str = "ERR count exceeds RESP2 integer range";

/// Execute one typed command against a borrowed store and return a RESP2 value.
///
/// Empty DEL and EXISTS lists are rejected even when constructed directly.
/// Library callers must bound argument sizes, operation work and retained
/// replies. The decoder and encoder enforce wire limits separately.
///
/// The executor adds no suspension beyond storage calls. Dropping a future
/// waiting for the store leaves it unchanged. An applied mutation is committed
/// even if the caller discards the response.
pub async fn execute(command: Command, store: &Store) -> Response {
    match command {
        Command::Ping(None) => Response::simple_string("PONG"),
        Command::Ping(Some(message)) | Command::Echo(message) => Response::bulk(message),
        Command::Set { key, value } => match store.set(&key, &value).await {
            Ok(()) => Response::simple_string("OK"),
            Err(error) => storage_error_response(error),
        },
        Command::Get(key) => store
            .get(&key)
            .await
            .map_or_else(Response::null, Response::bulk),
        Command::Del(keys) => {
            if keys.is_empty() {
                return Response::error(CommandError::WrongDelArity.message());
            }
            // Removals cannot exceed the number of arguments. Check before mutation.
            if i64::try_from(keys.len()).is_err() {
                return Response::error(COUNT_OUT_OF_RANGE);
            }
            count_response(store.del(&keys).await)
        }
        Command::Exists(keys) => {
            if keys.is_empty() {
                return Response::error(CommandError::WrongExistsArity.message());
            }
            count_response(store.exists(&keys).await)
        }
        Command::DbSize => count_response(store.dbsize().await),
        Command::Expire { key, seconds } => match store.expire(&key, seconds).await {
            Ok(applied) => Response::integer(i64::from(applied)),
            Err(error) => expiration_error_response(error),
        },
        Command::Ttl(key) => ttl_response(store.ttl(&key).await),
    }
}

fn expiration_error_response(error: ExpireError) -> Response {
    Response::error(match error {
        ExpireError::OutOfRange => CommandError::InvalidInteger.message(),
        ExpireError::ClockUnavailable => "ERR expiration clock unavailable",
    })
}

fn ttl_response(ttl: Ttl) -> Response {
    match ttl {
        Ttl::Missing => Response::integer(-2),
        Ttl::Permanent => Response::integer(-1),
        Ttl::RemainingMillis(ms) => {
            let seconds = ms / 1000 + u64::from(ms % 1000 >= 500);
            match i64::try_from(seconds) {
                Ok(seconds) => Response::integer(seconds),
                Err(_) => Response::error(COUNT_OUT_OF_RANGE),
            }
        }
    }
}

fn count_response(count: usize) -> Response {
    match i64::try_from(count) {
        Ok(count) => Response::integer(count),
        Err(_) => Response::error(COUNT_OUT_OF_RANGE),
    }
}

fn storage_error_response(error: StorageError) -> Response {
    Response::error(match error {
        StorageError::InvalidLimits => "ERR invalid storage limits",
        StorageError::EntryLimitExceeded => "ERR storage entry limit exceeded",
        StorageError::PayloadLimitExceeded => "ERR storage payload limit exceeded",
        StorageError::ReservationFailed => "ERR storage reservation failed",
    })
}
