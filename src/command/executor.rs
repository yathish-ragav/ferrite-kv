use crate::protocol::Response;
use crate::storage::{ExpireError, StorageError, Store, Ttl};

use super::{Command, CommandError};

#[cfg(test)]
mod tests;

#[cfg(test)]
thread_local! {
    pub(crate) static EXECUTOR_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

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
    execute_result(command, store).await.0
}

pub(crate) async fn execute_result(command: Command, store: &Store) -> (Response, bool) {
    #[cfg(test)]
    EXECUTOR_CALLS.with(|calls| calls.set(calls.get() + 1));
    let response = match command {
        Command::Ping(None) => Response::simple_string("PONG"),
        Command::Ping(Some(message)) | Command::Echo(message) => Response::bulk(message),
        Command::Set { key, value } => match store.set(&key, &value).await {
            Ok(()) => Response::simple_string("OK"),
            Err(error) => return (storage_error_response(error), true),
        },
        Command::Get(key) => store
            .get(&key)
            .await
            .map_or_else(Response::null, Response::bulk),
        Command::Del(keys) => {
            if keys.is_empty() {
                return (
                    Response::error(CommandError::WrongDelArity.message()),
                    false,
                );
            }
            // Removals cannot exceed the number of arguments. Check before mutation.
            if i64::try_from(keys.len()).is_err() {
                return (Response::error(COUNT_OUT_OF_RANGE), false);
            }
            count_response(store.del(&keys).await)
        }
        Command::Exists(keys) => {
            if keys.is_empty() {
                return (
                    Response::error(CommandError::WrongExistsArity.message()),
                    false,
                );
            }
            count_response(store.exists(&keys).await)
        }
        Command::DbSize => count_response(store.dbsize().await),
        Command::Expire { key, seconds } => match store.expire(&key, seconds).await {
            Ok(applied) => Response::integer(i64::from(applied)),
            Err(error) => return (expiration_error_response(error), true),
        },
        Command::Ttl(key) => ttl_response(store.ttl(&key).await),
    };
    (response, false)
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
        StorageError::MemoryLimitExceeded => "ERR storage memory limit exceeded",
        StorageError::EvictionRecordLimitExceeded => "ERR storage eviction record limit exceeded",
        StorageError::ReservationFailed => "ERR storage reservation failed",
    })
}

/// Only the bounded TCP path can hand commands to the file owner. Any
/// unexpected owner error must reach the supervisor without a wire reply.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[cfg(test)]
pub(crate) fn execute_persistent(
    command: Command,
    store: &mut crate::persistence::owner::FileOwner,
) -> Result<Response, crate::persistence::owner::Error> {
    execute_persistent_result(command, store).map(|(response, _)| response)
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) fn execute_persistent_result(
    command: Command,
    store: &mut crate::persistence::owner::FileOwner,
) -> Result<(Response, bool), crate::persistence::owner::Error> {
    use crate::persistence::owner::{Error, Rejection};

    let result = match command {
        Command::Set { key, value } => store
            .set(&key, &value)
            .map(|()| Response::simple_string("OK")),
        Command::Get(key) => store
            .get(&key)
            .map(|v| v.map_or_else(Response::null, Response::bulk)),
        Command::DbSize => store.dbsize().map(count_response),
        Command::Expire { key, seconds } => store
            .expire(&key, seconds)
            .map(|v| Response::integer(i64::from(v))),
        Command::Ttl(key) => store.ttl(&key).map(ttl_response),
        Command::Del(ref keys) | Command::Exists(ref keys) => {
            let delete = matches!(command, Command::Del(_));
            if keys.is_empty() {
                let error = if delete {
                    CommandError::WrongDelArity
                } else {
                    CommandError::WrongExistsArity
                };
                return Ok((Response::error(error.message()), false));
            }
            // Fixed scratch also bounds the DEL result before any mutation.
            let mut slices = [&[][..]; 63];
            let keys_ref = slices.get_mut(..keys.len()).ok_or(Error::Invariant)?;
            for (slot, key) in keys_ref.iter_mut().zip(keys) {
                *slot = key;
            }
            if delete {
                store.del(keys_ref)
            } else {
                store.exists(keys_ref)
            }
            .map(count_response)
        }
        Command::Ping(_) | Command::Echo(_) => return Err(Error::Invariant),
    };
    match result {
        Err(Error::Rejected(Rejection::Storage(error))) => {
            Ok((storage_error_response(error), true))
        }
        Err(Error::Rejected(Rejection::Expire(error))) => {
            Ok((expiration_error_response(error), true))
        }
        // Decoder and parser already bounded and validated these arguments.
        Err(Error::Rejected(Rejection::Arguments)) => Err(Error::Invariant),
        other => other.map(|response| (response, false)),
    }
}
