use std::io::{self, Read};

use super::{
    CodecError, Format, HEADER_BYTES, MAX_FILE_OFFSET, MAX_PAYLOAD_BYTES, Metadata, PROLOGUE_BYTES,
    Prologue, RecordHeader, TRAILER_BYTES, crc32c, decode_record_versioned, effect,
    format::MIN_PAYLOAD_BYTES,
};

/// Last complete structurally validated record boundary. Sequence zero
/// describes the validated prologue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefix {
    pub sequence: u64,
    pub time: u64,
    pub end_offset: u64,
    pub checksum: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tail {
    Clean,
    /// The available bytes are structurally consistent with a proper
    /// prefix of a record. This conveys no permission to repair.
    PossibleIncomplete {
        bytes: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrefixReport {
    pub prefix: Prefix,
    pub tail: Tail,
}

/// A structural failure or input read failure. The last structurally
/// validated boundary, when available, is diagnostic only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrefixError {
    pub last_valid: Option<Prefix>,
    pub kind: CodecError,
}

impl std::fmt::Display for PrefixError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.kind)?;
        if let Some(prefix) = self.last_valid {
            write!(
                f,
                " after sequence {} at offset {}",
                prefix.sequence, prefix.end_offset
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for PrefixError {}

fn read_exact(reader: &mut impl Read, mut bytes: &mut [u8]) -> Result<(), CodecError> {
    while !bytes.is_empty() {
        match reader.read(bytes) {
            Ok(0) => return Err(CodecError::Extent),
            Ok(n) if n <= bytes.len() => bytes = &mut bytes[n..],
            Ok(_) => return Err(CodecError::Extent),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CodecError::Io(e.kind())),
        }
    }
    Ok(())
}

fn expect_eof(reader: &mut impl Read) -> Result<(), CodecError> {
    loop {
        match reader.read(&mut [0]) {
            Ok(0) => return Ok(()),
            Ok(_) => return Err(CodecError::Extent),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CodecError::Io(e.kind())),
        }
    }
}

fn next_sequence(prefix: Prefix) -> Result<u64, CodecError> {
    prefix.sequence.checked_add(1).ok_or(CodecError::Sequence)
}

pub(super) fn validate_header(
    header: RecordHeader,
    prefix: Prefix,
    floor: u64,
) -> Result<(), CodecError> {
    if header.sequence != next_sequence(prefix)? {
        return Err(CodecError::Sequence);
    }
    if !(prefix.time..=floor).contains(&header.time) {
        return Err(CodecError::Timestamp);
    }
    if header.predecessor_crc != prefix.checksum {
        return Err(CodecError::Predecessor);
    }
    header.end_offset(prefix.end_offset)?;
    Ok(())
}

fn available(bytes: &[u8], start: usize, end: usize) -> &[u8] {
    &bytes[start.min(bytes.len())..end.min(bytes.len())]
}

/// Test an available big-endian field prefix against an inclusive range.
fn range_prefix(bytes: &[u8], min: &[u8], max: &[u8]) -> bool {
    bytes >= &min[..bytes.len()] && bytes <= &max[..bytes.len()]
}

fn validate_partial_header(
    format: Format,
    bytes: &[u8],
    prefix: Prefix,
    floor: u64,
) -> Result<(), CodecError> {
    if !format.record_magic().starts_with(available(bytes, 0, 4)) {
        return Err(CodecError::Magic);
    }
    if !next_sequence(prefix)?
        .to_be_bytes()
        .starts_with(available(bytes, 4, 12))
    {
        return Err(CodecError::Sequence);
    }
    if !range_prefix(
        available(bytes, 12, 20),
        &prefix.time.to_be_bytes(),
        &floor.to_be_bytes(),
    ) {
        return Err(CodecError::Timestamp);
    }
    let max_len = MAX_FILE_OFFSET
        .checked_sub(prefix.end_offset)
        .and_then(|n| n.checked_sub((HEADER_BYTES + TRAILER_BYTES) as u64))
        .ok_or(CodecError::Offset)?
        .min(MAX_PAYLOAD_BYTES as u64) as u32;
    let min_len = MIN_PAYLOAD_BYTES as u32;
    if max_len < min_len
        || !range_prefix(
            available(bytes, 20, 24),
            &min_len.to_be_bytes(),
            &max_len.to_be_bytes(),
        )
    {
        return Err(CodecError::Length);
    }
    if bytes.len() >= 24 {
        let time = u64::from_be_bytes(bytes[12..20].try_into().expect("complete field"));
        let len = u32::from_be_bytes(bytes[20..24].try_into().expect("complete field"));
        effect::inspect_payload_versioned(format, b"", len as usize, time)?;
    }
    if !prefix
        .checksum
        .to_be_bytes()
        .starts_with(available(bytes, 24, 28))
    {
        return Err(CodecError::Predecessor);
    }
    if bytes.len() >= 28 && !crc32c(&bytes[..28]).to_be_bytes().starts_with(&bytes[28..]) {
        return Err(CodecError::Checksum);
    }
    Ok(())
}

fn validate_marker(prefix: Prefix, metadata: Metadata) -> Result<(), CodecError> {
    // Sequence and offset must reach the synchronized boundary together.
    if prefix.sequence.cmp(&metadata.synchronized_sequence)
        != prefix.end_offset.cmp(&metadata.synchronized_end)
        || (prefix.sequence == metadata.synchronized_sequence
            && prefix.checksum != metadata.synchronized_crc)
    {
        return Err(CodecError::SynchronizedPrefix);
    }
    Ok(())
}

fn tail_allowed(prefix: Prefix, metadata: Metadata) -> Result<(), CodecError> {
    if prefix.sequence < metadata.synchronized_sequence {
        Err(CodecError::SynchronizedPrefix)
    } else {
        Ok(())
    }
}

/// Validate a prologue and records from a stable, measured stream extent.
/// The metadata slice must contain exactly one format-1 metadata file.
///
/// Reads tolerate fragmentation and Interrupted, but EOF must agree with
/// the supplied extent. Memory is bounded by one reusable record buffer
/// plus small parser scratch. Only structural checks are performed. The
/// caller is responsible for exclusive ownership and stable input.
pub fn validate_prefix(
    reader: impl Read,
    extent: u64,
    metadata: &[u8],
) -> Result<PrefixReport, PrefixError> {
    validate_prefix_versioned(Format::V1, reader, extent, metadata)
}

/// Structural validation with explicit format selection for the entire pair.
/// The same extent and diagnostic-only boundary contract as validate_prefix applies.
pub fn validate_prefix_versioned(
    format: Format,
    reader: impl Read,
    extent: u64,
    metadata: &[u8],
) -> Result<PrefixReport, PrefixError> {
    let metadata = Metadata::decode_versioned(format, metadata).map_err(|kind| PrefixError {
        last_valid: None,
        kind,
    })?;
    scan_versioned(format, reader, extent, metadata, |_, _| Ok(()))
}

/// Commit the diagnostic boundary only after the consumer has accepted
/// the borrowed record. No record reference can escape this iteration.
pub(super) fn scan<E: From<PrefixError>>(
    reader: impl Read,
    extent: u64,
    metadata: Metadata,
    mut consume: impl FnMut(Prefix, super::Record<'_>) -> Result<(), E>,
) -> Result<PrefixReport, E> {
    scan_versioned(Format::V1, reader, extent, metadata, |previous, record| {
        let record = record.into_legacy().map_err(|kind| PrefixError {
            last_valid: Some(previous),
            kind,
        })?;
        consume(previous, record)
    })
}

pub(super) fn scan_versioned<E: From<PrefixError>>(
    format: Format,
    mut reader: impl Read,
    extent: u64,
    metadata: Metadata,
    mut consume: impl FnMut(Prefix, super::VersionedRecord<'_>) -> Result<(), E>,
) -> Result<PrefixReport, E> {
    let initial_error = |kind| {
        E::from(PrefixError {
            last_valid: None,
            kind,
        })
    };
    if !(PROLOGUE_BYTES as u64..=MAX_FILE_OFFSET).contains(&extent) {
        return Err(initial_error(CodecError::Extent));
    }
    if metadata.synchronized_end > extent {
        return Err(initial_error(CodecError::SynchronizedPrefix));
    }
    let mut prologue_bytes = [0; PROLOGUE_BYTES];
    read_exact(&mut reader, &mut prologue_bytes).map_err(initial_error)?;
    let prologue = Prologue::decode_versioned(format, &prologue_bytes).map_err(initial_error)?;
    if prologue.database_id != metadata.database_id {
        return Err(initial_error(CodecError::Identity));
    }
    let mut prefix = Prefix {
        sequence: 0,
        time: 0,
        end_offset: PROLOGUE_BYTES as u64,
        checksum: prologue.checksum_versioned(format),
    };
    validate_marker(prefix, metadata).map_err(initial_error)?;
    let mut buffer = Vec::new();
    loop {
        let failure = |kind| {
            E::from(PrefixError {
                last_valid: Some(prefix),
                kind,
            })
        };
        let left = extent - prefix.end_offset;
        if left == 0 {
            tail_allowed(prefix, metadata).map_err(failure)?;
            expect_eof(&mut reader).map_err(failure)?;
            return Ok(PrefixReport {
                prefix,
                tail: Tail::Clean,
            });
        }
        let mut header_bytes = [0; HEADER_BYTES];
        let header_len = left.min(HEADER_BYTES as u64) as usize;
        read_exact(&mut reader, &mut header_bytes[..header_len]).map_err(failure)?;
        if header_len < HEADER_BYTES {
            tail_allowed(prefix, metadata).map_err(failure)?;
            validate_partial_header(format, &header_bytes[..header_len], prefix, metadata.floor)
                .map_err(failure)?;
            expect_eof(&mut reader).map_err(failure)?;
            return Ok(PrefixReport {
                prefix,
                tail: Tail::PossibleIncomplete { bytes: left },
            });
        }
        let header = RecordHeader::decode_versioned(format, &header_bytes).map_err(failure)?;
        validate_header(header, prefix, metadata.floor).map_err(failure)?;
        let record_len = header.record_len().map_err(failure)?;
        let available_len = left.min(record_len as u64) as usize;
        buffer.clear();
        buffer
            .try_reserve_exact(available_len)
            .map_err(|_| failure(CodecError::Allocation))?;
        buffer.extend_from_slice(&header_bytes);
        buffer.resize(available_len, 0);
        read_exact(&mut reader, &mut buffer[HEADER_BYTES..]).map_err(failure)?;

        if available_len < record_len {
            tail_allowed(prefix, metadata).map_err(failure)?;
            let payload_end = record_len - TRAILER_BYTES;
            let payload = &buffer[HEADER_BYTES..available_len.min(payload_end)];
            effect::inspect_payload_versioned(
                format,
                payload,
                header.payload_len as usize,
                header.time,
            )
            .map_err(failure)?;
            if available_len >= payload_end
                && !crc32c(&buffer[..payload_end])
                    .to_be_bytes()
                    .starts_with(&buffer[payload_end..])
            {
                return Err(failure(CodecError::Checksum));
            }
            expect_eof(&mut reader).map_err(failure)?;
            return Ok(PrefixReport {
                prefix,
                tail: Tail::PossibleIncomplete { bytes: left },
            });
        }

        let record = decode_record_versioned(format, &buffer).map_err(failure)?;
        let next = Prefix {
            sequence: header.sequence,
            time: header.time,
            end_offset: header.end_offset(prefix.end_offset).map_err(failure)?,
            checksum: record.checksum,
        };
        validate_marker(next, metadata).map_err(failure)?;
        consume(prefix, record)?;
        prefix = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_two_partial_header_obeys_exact_remaining_offset_and_sequence() {
        let prefix = Prefix {
            sequence: u64::MAX - 1,
            time: u64::MAX - 1,
            end_offset: MAX_FILE_OFFSET - 55,
            checksum: 0xdeadbeef,
        };
        let header = RecordHeader {
            sequence: u64::MAX,
            time: u64::MAX,
            payload_len: 19,
            predecessor_crc: prefix.checksum,
        };
        let bytes = header.encode_versioned(Format::V2).unwrap();
        for cut in 1..HEADER_BYTES {
            assert_eq!(
                validate_partial_header(Format::V2, &bytes[..cut], prefix, u64::MAX),
                Ok(())
            );
        }
        assert_eq!(validate_header(header, prefix, u64::MAX), Ok(()));
        assert_eq!(header.end_offset(prefix.end_offset), Ok(MAX_FILE_OFFSET));
        let exhausted = Prefix {
            sequence: u64::MAX,
            ..prefix
        };
        assert_eq!(
            validate_partial_header(Format::V2, &bytes[..1], exhausted, u64::MAX),
            Err(CodecError::Sequence)
        );
        let too_short = Prefix {
            end_offset: prefix.end_offset + 1,
            ..prefix
        };
        assert_eq!(
            validate_partial_header(Format::V2, &bytes[..1], too_short, u64::MAX),
            Err(CodecError::Length)
        );
        assert_eq!(
            validate_header(header, too_short, u64::MAX),
            Err(CodecError::Offset)
        );
        for (index, error) in [
            (3, CodecError::Magic),
            (4, CodecError::Sequence),
            (12, CodecError::Timestamp),
            (20, CodecError::Length),
            (24, CodecError::Predecessor),
            (28, CodecError::Checksum),
        ] {
            let mut bad = bytes;
            bad[index] ^= 1;
            assert_eq!(
                validate_partial_header(Format::V2, &bad[..index + 1], prefix, u64::MAX),
                Err(error)
            );
        }
    }

    #[test]
    fn checks_sequence_and_offset_exhaustion() {
        let prefix = Prefix {
            sequence: u64::MAX,
            time: 0,
            end_offset: 24,
            checksum: 0,
        };
        assert_eq!(next_sequence(prefix), Err(CodecError::Sequence));
        let header = RecordHeader {
            sequence: 1,
            time: 0,
            payload_len: 1,
            predecessor_crc: 0,
        };
        assert_eq!(header.end_offset(MAX_FILE_OFFSET - 37), Ok(MAX_FILE_OFFSET));
        assert_eq!(
            header.end_offset(MAX_FILE_OFFSET - 36),
            Err(CodecError::Offset)
        );
        assert_eq!(header.end_offset(u64::MAX), Err(CodecError::Offset));
        assert_eq!(header.end_offset(23), Err(CodecError::Offset));
    }
}
