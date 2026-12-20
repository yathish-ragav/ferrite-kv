use std::io::{self, Write};

use super::{CodecError, Effect, VersionedEffect, effect};

pub const PROLOGUE_BYTES: usize = 24;
pub const HEADER_BYTES: usize = 32;
pub const TRAILER_BYTES: usize = 4;
pub const METADATA_BYTES: usize = 52;
pub const MAX_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_RECORD_BYTES: usize = HEADER_BYTES + MAX_PAYLOAD_BYTES + TRAILER_BYTES;
// DEL of one empty key is the shortest structurally legal payload.
pub(super) const MIN_PAYLOAD_BYTES: usize = 19;
/// Both formats use signed 64-bit file offsets.
pub const MAX_FILE_OFFSET: u64 = i64::MAX as u64;

/// Explicit format selection for structural codec operations.
/// Prologue, Metadata and RecordHeader carry the common fields; callers
/// select the same format for every version-aware operation on a pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    V1,
    V2,
}

impl Format {
    fn prologue_magic(self) -> &'static [u8; 4] {
        match self {
            Self::V1 => b"FKA1",
            Self::V2 => b"FKA2",
        }
    }

    fn metadata_magic(self) -> &'static [u8; 4] {
        match self {
            Self::V1 => b"FKM1",
            Self::V2 => b"FKM2",
        }
    }

    pub(super) fn record_magic(self) -> &'static [u8; 4] {
        match self {
            Self::V1 => b"FKR1",
            Self::V2 => b"FKR2",
        }
    }
}

// The reflected Castagnoli polynomial. Generate the small fixed table at
// compile time so the codec needs no dependency or runtime initialization.
const fn crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = (crc >> 1) ^ if crc & 1 != 0 { 0x82f63b78 } else { 0 };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC_TABLE: [u32; 256] = crc_table();

pub fn crc32c(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, byte| {
        (crc >> 8) ^ CRC_TABLE[((crc as u8) ^ byte) as usize]
    })
}

fn verify_crc(bytes: &[u8], crc: &[u8]) -> Result<(), CodecError> {
    if crc == crc32c(bytes).to_be_bytes() {
        Ok(())
    } else {
        Err(CodecError::Checksum)
    }
}

fn stamp_crc(bytes: &mut [u8]) {
    let (body, trailer) = bytes.split_at_mut(bytes.len() - TRAILER_BYTES);
    trailer.copy_from_slice(&crc32c(body).to_be_bytes());
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(bytes[offset..offset + 4].try_into().expect("fixed field"))
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_be_bytes(bytes[offset..offset + 8].try_into().expect("fixed field"))
}

fn verify_fixed(bytes: &[u8], size: usize, magic: &[u8; 4]) -> Result<(), CodecError> {
    if bytes.len() != size {
        return Err(CodecError::Length);
    }
    if &bytes[..4] != magic {
        return Err(CodecError::Magic);
    }
    verify_crc(&bytes[..size - 4], &bytes[size - 4..])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prologue {
    pub database_id: [u8; 16],
}

impl Prologue {
    pub fn encode(self) -> [u8; PROLOGUE_BYTES] {
        self.encode_versioned(Format::V1)
    }

    pub fn encode_versioned(self, format: Format) -> [u8; PROLOGUE_BYTES] {
        let mut bytes = [0; PROLOGUE_BYTES];
        bytes[..4].copy_from_slice(format.prologue_magic());
        bytes[4..20].copy_from_slice(&self.database_id);
        stamp_crc(&mut bytes);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        Self::decode_versioned(Format::V1, bytes)
    }

    pub fn decode_versioned(format: Format, bytes: &[u8]) -> Result<Self, CodecError> {
        verify_fixed(bytes, PROLOGUE_BYTES, format.prologue_magic())?;
        Ok(Self {
            database_id: bytes[4..20].try_into().expect("fixed field"),
        })
    }

    pub fn checksum(self) -> u32 {
        self.checksum_versioned(Format::V1)
    }

    pub fn checksum_versioned(self, format: Format) -> u32 {
        u32_at(&self.encode_versioned(format), 20)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub database_id: [u8; 16],
    pub floor: u64,
    pub synchronized_sequence: u64,
    pub synchronized_end: u64,
    pub synchronized_crc: u32,
}

impl Metadata {
    pub fn initial(prologue: Prologue) -> Self {
        Self::initial_versioned(Format::V1, prologue)
    }

    pub fn initial_versioned(format: Format, prologue: Prologue) -> Self {
        Self {
            database_id: prologue.database_id,
            floor: 0,
            synchronized_sequence: 0,
            synchronized_end: PROLOGUE_BYTES as u64,
            synchronized_crc: prologue.checksum_versioned(format),
        }
    }

    fn validate(self) -> Result<(), CodecError> {
        let start = PROLOGUE_BYTES as u64;
        if !(start..=MAX_FILE_OFFSET).contains(&self.synchronized_end)
            || (self.synchronized_sequence == 0) != (self.synchronized_end == start)
        {
            return Err(CodecError::Offset);
        }
        let data_bytes = self.synchronized_end - start;
        let min_record = (HEADER_BYTES + MIN_PAYLOAD_BYTES + TRAILER_BYTES) as u64;
        if self.synchronized_sequence > data_bytes / min_record
            || self.synchronized_sequence < data_bytes.div_ceil(MAX_RECORD_BYTES as u64)
        {
            return Err(CodecError::SynchronizedPrefix);
        }
        Ok(())
    }

    pub fn encode(self) -> Result<[u8; METADATA_BYTES], CodecError> {
        self.encode_versioned(Format::V1)
    }

    pub fn encode_versioned(self, format: Format) -> Result<[u8; METADATA_BYTES], CodecError> {
        self.validate()?;
        let mut bytes = [0; METADATA_BYTES];
        bytes[..4].copy_from_slice(format.metadata_magic());
        bytes[4..20].copy_from_slice(&self.database_id);
        bytes[20..28].copy_from_slice(&self.floor.to_be_bytes());
        bytes[28..36].copy_from_slice(&self.synchronized_sequence.to_be_bytes());
        bytes[36..44].copy_from_slice(&self.synchronized_end.to_be_bytes());
        bytes[44..48].copy_from_slice(&self.synchronized_crc.to_be_bytes());
        stamp_crc(&mut bytes);
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        Self::decode_versioned(Format::V1, bytes)
    }

    pub fn decode_versioned(format: Format, bytes: &[u8]) -> Result<Self, CodecError> {
        verify_fixed(bytes, METADATA_BYTES, format.metadata_magic())?;
        let metadata = Self {
            database_id: bytes[4..20].try_into().expect("fixed field"),
            floor: u64_at(bytes, 20),
            synchronized_sequence: u64_at(bytes, 28),
            synchronized_end: u64_at(bytes, 36),
            synchronized_crc: u32_at(bytes, 44),
        };
        metadata.validate()?;
        Ok(metadata)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordHeader {
    pub sequence: u64,
    pub time: u64,
    pub payload_len: u32,
    pub predecessor_crc: u32,
}

impl RecordHeader {
    pub fn record_len(self) -> Result<usize, CodecError> {
        if self.sequence == 0 {
            return Err(CodecError::Sequence);
        }
        let len = usize::try_from(self.payload_len).map_err(|_| CodecError::Length)?;
        if !(1..=MAX_PAYLOAD_BYTES).contains(&len) {
            return Err(CodecError::Length);
        }
        HEADER_BYTES
            .checked_add(len)
            .and_then(|n| n.checked_add(TRAILER_BYTES))
            .ok_or(CodecError::Length)
    }

    pub fn end_offset(self, start: u64) -> Result<u64, CodecError> {
        let len = u64::try_from(self.record_len()?).map_err(|_| CodecError::Offset)?;
        start
            .checked_add(len)
            .filter(|&end| end <= MAX_FILE_OFFSET && start >= PROLOGUE_BYTES as u64)
            .ok_or(CodecError::Offset)
    }

    pub fn encode(self) -> Result<[u8; HEADER_BYTES], CodecError> {
        self.encode_versioned(Format::V1)
    }

    pub fn encode_versioned(self, format: Format) -> Result<[u8; HEADER_BYTES], CodecError> {
        self.record_len()?;
        let mut bytes = [0; HEADER_BYTES];
        bytes[..4].copy_from_slice(format.record_magic());
        bytes[4..12].copy_from_slice(&self.sequence.to_be_bytes());
        bytes[12..20].copy_from_slice(&self.time.to_be_bytes());
        bytes[20..24].copy_from_slice(&self.payload_len.to_be_bytes());
        bytes[24..28].copy_from_slice(&self.predecessor_crc.to_be_bytes());
        stamp_crc(&mut bytes);
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        Self::decode_versioned(Format::V1, bytes)
    }

    pub fn decode_versioned(format: Format, bytes: &[u8]) -> Result<Self, CodecError> {
        verify_fixed(bytes, HEADER_BYTES, format.record_magic())?;
        let header = Self {
            sequence: u64_at(bytes, 4),
            time: u64_at(bytes, 12),
            payload_len: u32_at(bytes, 20),
            predecessor_crc: u32_at(bytes, 24),
        };
        header.record_len()?;
        Ok(header)
    }
}

/// A complete structurally valid record, borrowing its binary payload.
#[derive(Debug, PartialEq, Eq)]
pub struct Record<'a> {
    pub header: RecordHeader,
    pub effect: Effect<'a>,
    pub checksum: u32,
}

/// A complete record decoded under the explicitly selected format.
#[derive(Debug, PartialEq, Eq)]
pub struct VersionedRecord<'a> {
    pub format: Format,
    pub header: RecordHeader,
    pub effect: VersionedEffect<'a>,
    pub checksum: u32,
}

/// Encode a complete record with one fallible reservation. The caller
/// supplies its sequence and predecessor from the ordered log state.
pub fn encode_record(
    sequence: u64,
    time: u64,
    predecessor_crc: u32,
    effect: &Effect<'_>,
) -> Result<Vec<u8>, CodecError> {
    let mut bytes = Vec::new();
    encode_into(&mut bytes, sequence, time, predecessor_crc, effect)?;
    Ok(bytes)
}

pub(super) fn encode_into(
    bytes: &mut Vec<u8>,
    sequence: u64,
    time: u64,
    predecessor_crc: u32,
    effect: &Effect<'_>,
) -> Result<(RecordHeader, u32), CodecError> {
    encode_legacy_into(bytes, Format::V1, sequence, time, predecessor_crc, effect)
}

pub(super) fn encode_into_versioned(
    bytes: &mut Vec<u8>,
    format: Format,
    sequence: u64,
    time: u64,
    predecessor_crc: u32,
    effect: &VersionedEffect<'_>,
) -> Result<(RecordHeader, u32), CodecError> {
    encode_payload_into(
        bytes,
        format,
        sequence,
        time,
        predecessor_crc,
        effect::encoding_versioned(format, effect, time)?,
    )
}

pub fn encode_record_versioned(
    format: Format,
    sequence: u64,
    time: u64,
    predecessor_crc: u32,
    effect: &VersionedEffect<'_>,
) -> Result<Vec<u8>, CodecError> {
    let mut bytes = Vec::new();
    encode_into_versioned(&mut bytes, format, sequence, time, predecessor_crc, effect)?;
    Ok(bytes)
}

/// Encode and write one complete record, tolerating short writes and
/// interruption. Validation and reservation failures occur before the
/// first write. A writer error may have left a partial record.
pub fn write_record_versioned(
    mut writer: impl Write,
    format: Format,
    sequence: u64,
    time: u64,
    predecessor_crc: u32,
    effect: &VersionedEffect<'_>,
) -> io::Result<()> {
    let bytes = encode_record_versioned(format, sequence, time, predecessor_crc, effect).map_err(
        |error| match error {
            CodecError::Allocation => io::ErrorKind::OutOfMemory.into(),
            _ => io::Error::new(io::ErrorKind::InvalidInput, error),
        },
    )?;
    writer.write_all(&bytes)
}

pub(super) fn encode_legacy_into(
    bytes: &mut Vec<u8>,
    format: Format,
    sequence: u64,
    time: u64,
    predecessor_crc: u32,
    effect: &Effect<'_>,
) -> Result<(RecordHeader, u32), CodecError> {
    encode_payload_into(
        bytes,
        format,
        sequence,
        time,
        predecessor_crc,
        effect::encoding(effect, time)?,
    )
}

fn encode_payload_into(
    bytes: &mut Vec<u8>,
    format: Format,
    sequence: u64,
    time: u64,
    predecessor_crc: u32,
    payload: effect::Encoding<'_, '_>,
) -> Result<(RecordHeader, u32), CodecError> {
    let header = RecordHeader {
        sequence,
        time,
        payload_len: u32::try_from(payload.len()).map_err(|_| CodecError::Length)?,
        predecessor_crc,
    };
    bytes.clear();
    bytes
        .try_reserve_exact(header.record_len()?)
        .map_err(|_| CodecError::Allocation)?;
    bytes.extend_from_slice(&header.encode_versioned(format)?);
    payload.append_to(bytes);
    let checksum = crc32c(bytes);
    bytes.extend_from_slice(&checksum.to_be_bytes());
    Ok((header, checksum))
}

pub fn decode_record(bytes: &[u8]) -> Result<Record<'_>, CodecError> {
    decode_record_versioned(Format::V1, bytes)?.into_legacy()
}

impl<'a> VersionedRecord<'a> {
    pub(super) fn into_legacy(self) -> Result<Record<'a>, CodecError> {
        match self.effect {
            VersionedEffect::Legacy(effect) if self.format == Format::V1 => Ok(Record {
                header: self.header,
                effect,
                checksum: self.checksum,
            }),
            _ => Err(CodecError::Effect),
        }
    }
}

pub fn decode_record_versioned(
    format: Format,
    bytes: &[u8],
) -> Result<VersionedRecord<'_>, CodecError> {
    let header = RecordHeader::decode_versioned(
        format,
        bytes.get(..HEADER_BYTES).ok_or(CodecError::Length)?,
    )?;
    if bytes.len() != header.record_len()? {
        return Err(CodecError::Length);
    }
    let body_end = bytes.len() - TRAILER_BYTES;
    verify_crc(&bytes[..body_end], &bytes[body_end..])?;
    let effect =
        effect::decode_effect_versioned(format, &bytes[HEADER_BYTES..body_end], header.time)?;
    Ok(VersionedRecord {
        format,
        header,
        effect,
        checksum: u32_at(bytes, body_end),
    })
}
