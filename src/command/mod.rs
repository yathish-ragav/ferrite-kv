//! Binary-safe command validation and execution, independent of transport.

use bytes::Bytes;

use crate::protocol::Request;

pub(crate) mod connection;
mod executor;
pub(crate) mod metadata;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use executor::EXECUTOR_CALLS;
pub use executor::execute;
#[cfg(all(test, target_os = "linux", target_env = "gnu"))]
pub(crate) use executor::execute_persistent;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) use executor::execute_persistent_result;
pub(crate) use executor::execute_result;

/// Parsed commands. Multi-key arguments retain their order and duplicates.
#[derive(PartialEq, Eq)]
pub enum Command {
    Ping(Option<Bytes>),
    Echo(Bytes),
    Set { key: Bytes, value: Bytes },
    Get(Bytes),
    Del(Vec<Bytes>),
    Exists(Vec<Bytes>),
    DbSize,
    Expire { key: Bytes, seconds: i64 },
    Ttl(Bytes),
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Command { [redacted] }")
    }
}

impl Command {
    /// Consume a decoded request without copying payloads.
    ///
    /// The decoder bounds requests and gives each payload independent backing.
    /// Other callers must enforce equivalent limits and ownership before
    /// retaining arguments. Parsing does not detach slices from larger buffers.
    pub fn parse(request: Request) -> Result<Self, CommandError> {
        let mut args = request.into_args().into_iter();
        let name = args.next().ok_or(CommandError::EmptyRequest)?;

        if name.eq_ignore_ascii_case(b"PING") {
            match args.len() {
                0 | 1 => Ok(Self::Ping(args.next())),
                _ => Err(CommandError::WrongPingArity),
            }
        } else if name.eq_ignore_ascii_case(b"ECHO") {
            match (args.next(), args.next()) {
                (Some(message), None) => Ok(Self::Echo(message)),
                _ => Err(CommandError::WrongEchoArity),
            }
        } else if name.eq_ignore_ascii_case(b"SET") {
            match (args.next(), args.next(), args.next()) {
                (Some(key), Some(value), None) => Ok(Self::Set { key, value }),
                (_, _, Some(_)) => Err(CommandError::UnsupportedSetOptions),
                _ => Err(CommandError::WrongSetArity),
            }
        } else if name.eq_ignore_ascii_case(b"GET") {
            match (args.next(), args.next()) {
                (Some(key), None) => Ok(Self::Get(key)),
                _ => Err(CommandError::WrongGetArity),
            }
        } else if name.eq_ignore_ascii_case(b"DEL") {
            if args.len() == 0 {
                return Err(CommandError::WrongDelArity);
            }
            Ok(Self::Del(args.collect()))
        } else if name.eq_ignore_ascii_case(b"EXISTS") {
            if args.len() == 0 {
                return Err(CommandError::WrongExistsArity);
            }
            Ok(Self::Exists(args.collect()))
        } else if name.eq_ignore_ascii_case(b"DBSIZE") {
            if args.len() != 0 {
                return Err(CommandError::WrongDbSizeArity);
            }
            Ok(Self::DbSize)
        } else if name.eq_ignore_ascii_case(b"EXPIRE") {
            match (args.next(), args.next(), args.next()) {
                (Some(key), Some(seconds), None) => Ok(Self::Expire {
                    key,
                    seconds: parse_seconds(&seconds).ok_or(CommandError::InvalidInteger)?,
                }),
                _ => Err(CommandError::WrongExpireArity),
            }
        } else if name.eq_ignore_ascii_case(b"TTL") {
            match (args.next(), args.next()) {
                (Some(key), None) => Ok(Self::Ttl(key)),
                _ => Err(CommandError::WrongTtlArity),
            }
        } else {
            Err(CommandError::UnsupportedCommand)
        }
    }
}

/// Canonical ASCII decimal, accumulating negatives directly to admit i64::MIN.
fn parse_seconds(bytes: &[u8]) -> Option<i64> {
    if bytes.len() > 20 {
        return None;
    }
    if bytes == b"0" {
        return Some(0);
    }
    let (negative, digits) = match bytes.strip_prefix(b"-") {
        Some(digits) => (true, digits),
        None => (false, bytes),
    };
    if !matches!(digits.first(), Some(b'1'..=b'9')) {
        return None;
    }
    let mut value = 0i64;
    for &digit in digits {
        if !digit.is_ascii_digit() {
            return None;
        }
        let digit = i64::from(digit - b'0');
        value = value.checked_mul(10)?;
        value = if negative {
            value.checked_sub(digit)?
        } else {
            value.checked_add(digit)?
        };
    }
    Some(value)
}

/// Recoverable command errors contain no client-supplied data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandError {
    EmptyRequest,
    UnsupportedCommand,
    WrongPingArity,
    WrongEchoArity,
    WrongSetArity,
    UnsupportedSetOptions,
    WrongGetArity,
    WrongDelArity,
    WrongExistsArity,
    WrongDbSizeArity,
    WrongExpireArity,
    WrongTtlArity,
    InvalidInteger,
}

impl CommandError {
    /// Static error body for the RESP2 encoder, without framing.
    pub fn message(self) -> &'static str {
        match self {
            Self::EmptyRequest => "ERR empty request",
            Self::UnsupportedCommand => "ERR unsupported command",
            Self::WrongPingArity => "ERR wrong number of arguments for PING",
            Self::WrongEchoArity => "ERR wrong number of arguments for ECHO",
            Self::WrongSetArity => "ERR wrong number of arguments for SET",
            Self::UnsupportedSetOptions => "ERR unsupported SET options",
            Self::WrongGetArity => "ERR wrong number of arguments for GET",
            Self::WrongDelArity => "ERR wrong number of arguments for DEL",
            Self::WrongExistsArity => "ERR wrong number of arguments for EXISTS",
            Self::WrongDbSizeArity => "ERR wrong number of arguments for DBSIZE",
            Self::WrongExpireArity => "ERR wrong number of arguments for EXPIRE",
            Self::WrongTtlArity => "ERR wrong number of arguments for TTL",
            Self::InvalidInteger => "ERR value is not an integer or out of range",
        }
    }
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for CommandError {}
