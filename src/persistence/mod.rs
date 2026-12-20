//! Versioned AOF records, structural validation and semantic replay.
//!
//! A structurally valid effect is not necessarily applicable to a database.
//! Read-only validation is separate from the Linux file owner and offline repair.

mod effect;
mod format;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub mod owner;
mod prefix;
pub(crate) mod replay;

pub(crate) use effect::{MAX_BULK, set_payload_size, validate_del_bounds};
pub use replay::{
    ReplayError, ReplayFailure, ReplayOptions, ReplayReport, validate_replay,
    validate_replay_versioned,
};

pub use effect::{
    Effect, VersionedEffect, decode_effect, decode_effect_versioned, encode_effect,
    encode_effect_versioned,
};
pub use format::{
    Format, HEADER_BYTES, MAX_FILE_OFFSET, MAX_PAYLOAD_BYTES, MAX_RECORD_BYTES, METADATA_BYTES,
    Metadata, PROLOGUE_BYTES, Prologue, Record, RecordHeader, TRAILER_BYTES, VersionedRecord,
    crc32c, decode_record, decode_record_versioned, encode_record, encode_record_versioned,
    write_record_versioned,
};
pub use prefix::{
    Prefix, PrefixError, PrefixReport, Tail, validate_prefix, validate_prefix_versioned,
};

/// Static diagnostics. Never retain record contents in an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecError {
    Length,
    Magic,
    Checksum,
    Sequence,
    Timestamp,
    Offset,
    Predecessor,
    Identity,
    SynchronizedPrefix,
    Effect,
    Allocation,
    Extent,
    Io(std::io::ErrorKind),
}

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Length => "invalid AOF length",
            Self::Magic => "unknown AOF format",
            Self::Checksum => "AOF checksum mismatch",
            Self::Sequence => "invalid AOF sequence",
            Self::Timestamp => "invalid AOF timestamp",
            Self::Offset => "invalid AOF offset",
            Self::Predecessor => "AOF predecessor mismatch",
            Self::Identity => "AOF database identity mismatch",
            Self::SynchronizedPrefix => "AOF synchronized prefix mismatch",
            Self::Effect => "invalid canonical AOF effect",
            Self::Allocation => "AOF buffer reservation failed",
            Self::Extent => "AOF extent mismatch",
            Self::Io(_) => "AOF read failed",
        })
    }
}

impl std::error::Error for CodecError {}

#[cfg(test)]
mod tests;

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) mod runtime;
