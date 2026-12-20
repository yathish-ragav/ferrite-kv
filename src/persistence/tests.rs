use std::io::{self, Read};

use super::*;

fn prologue() -> Prologue {
    Prologue {
        database_id: std::array::from_fn(|i| i as u8),
    }
}

fn metadata(floor: u64) -> Metadata {
    Metadata {
        floor,
        ..Metadata::initial(prologue())
    }
}

fn hex(s: &str) -> Vec<u8> {
    let (pairs, remainder) = s.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

// Frozen using a separate bit-at-a-time Castagnoli reference and
// big-endian field packing. The DEL also illustrates that structural
// validation alone cannot prove that all listed keys were live.
const GOLDEN_PROLOGUE: &str = "464b4131000102030405060708090a0b0c0d0e0f19630fce";
const GOLDEN_SET: &str = "464b5231000000000000000100000000000000000000001e19630fce2359c6f42a330d0a24330d0a5345540d0a24330d0a6100ff0d0a24320d0a0d0a0d0a011d1766";
const GOLDEN_EXPIRE: &str = "464b5231000000000000000200000000000003e800000026011d1766c541ad4f2a330d0a24390d0a5045585049524541540d0a24330d0a6100ff0d0a24340d0a333030300d0ace461212";
const GOLDEN_DEL: &str = "464b523100000000000000030000000000000bb80000001cce461212c1a944a92a330d0a24330d0a44454c0d0a24330d0a6100ff0d0a24300d0a0d0a97a94d56";
const GOLDEN_METADATA: &str = "464b4d31000102030405060708090a0b0c0d0e0f0000000000000bb8000000000000000300000000000000e497a94d562935e94d";

fn golden_log() -> Vec<u8> {
    [GOLDEN_PROLOGUE, GOLDEN_SET, GOLDEN_EXPIRE, GOLDEN_DEL]
        .into_iter()
        .flat_map(hex)
        .collect()
}

fn scan(log: &[u8], m: Metadata) -> Result<PrefixReport, PrefixError> {
    let bytes = m.encode().map_err(|kind| PrefixError {
        last_valid: None,
        kind,
    })?;
    validate_prefix(log, log.len() as u64, &bytes)
}

fn append_raw(log: &mut Vec<u8>, sequence: u64, time: u64, predecessor_crc: u32, payload: &[u8]) {
    let header = RecordHeader {
        sequence,
        time,
        payload_len: payload.len() as u32,
        predecessor_crc,
    };
    let start = log.len();
    log.extend_from_slice(&header.encode().unwrap());
    log.extend_from_slice(payload);
    log.extend_from_slice(&crc32c(&log[start..]).to_be_bytes());
}

fn refresh_crc(bytes: &mut [u8]) {
    let end = bytes.len() - 4;
    let crc = crc32c(&bytes[..end]).to_be_bytes();
    bytes[end..].copy_from_slice(&crc);
}

#[test]
fn crc32c_reference_vectors() {
    assert_eq!(crc32c(b""), 0);
    assert_eq!(crc32c(b"123456789"), 0xe3069283);
    assert_eq!(crc32c(&[0; 32]), 0x8a9136aa);
    assert_eq!(crc32c(&[255; 32]), 0x62a8ab43);
}

#[test]
fn golden_file_and_record_codecs() {
    assert_eq!(prologue().encode().as_slice(), hex(GOLDEN_PROLOGUE));
    assert_eq!(Prologue::decode(&hex(GOLDEN_PROLOGUE)).unwrap(), prologue());
    let fixtures = [
        (
            1,
            0,
            0x19630fce,
            Effect::Set {
                key: b"a\0\xff",
                value: b"\r\n",
            },
            GOLDEN_SET,
        ),
        (
            2,
            1000,
            0x011d1766,
            Effect::PexpireAt {
                key: b"a\0\xff",
                deadline: 3000,
            },
            GOLDEN_EXPIRE,
        ),
        (
            3,
            3000,
            0xce461212,
            Effect::Del(vec![b"a\0\xff", b""]),
            GOLDEN_DEL,
        ),
    ];
    for (seq, time, crc, effect, fixture) in fixtures {
        let bytes = hex(fixture);
        assert_eq!(encode_record(seq, time, crc, &effect).unwrap(), bytes);
        let record = decode_record(&bytes).unwrap();
        assert_eq!(record.header.sequence, seq);
        assert_eq!(record.header.time, time);
        assert_eq!(record.header.predecessor_crc, crc);
        assert_eq!(record.effect, effect);
        assert_eq!(record.header.encode().unwrap(), bytes[..HEADER_BYTES]);
        assert_eq!(
            encode_effect(&effect, time).unwrap(),
            bytes[HEADER_BYTES..bytes.len() - 4]
        );
    }
    let m = Metadata {
        database_id: prologue().database_id,
        floor: 3000,
        synchronized_sequence: 3,
        synchronized_end: 228,
        synchronized_crc: 0x97a94d56,
    };
    assert_eq!(m.encode().unwrap().as_slice(), hex(GOLDEN_METADATA));
    assert_eq!(Metadata::decode(&hex(GOLDEN_METADATA)).unwrap(), m);
    let log = golden_log();
    let report = scan(&log, m).unwrap();
    assert_eq!(
        report,
        PrefixReport {
            prefix: Prefix {
                sequence: 3,
                time: 3000,
                end_offset: 228,
                checksum: 0x97a94d56
            },
            tail: Tail::Clean
        }
    );
}

#[test]
fn empty_database_and_read_only_floor_advance() {
    let p = prologue().encode();
    for floor in [0, 4000, u64::MAX] {
        let report = scan(&p, metadata(floor)).unwrap();
        assert_eq!(
            report.prefix,
            Prefix {
                sequence: 0,
                time: 0,
                end_offset: 24,
                checksum: prologue().checksum()
            }
        );
        assert_eq!(report.tail, Tail::Clean);
    }
    let effect = Effect::Set {
        key: b"",
        value: b"",
    };
    let bytes = encode_record(1, u64::MAX, prologue().checksum(), &effect).unwrap();
    assert_eq!(decode_record(&bytes).unwrap().effect, effect);
}

#[test]
fn effect_limits_and_binary_roundtrips() {
    let max = vec![0xff; 1024 * 1024];
    let almost = vec![b'\r'; 1024 * 1024 - 37];
    let effect = Effect::Set {
        key: &max,
        value: &almost,
    };
    let encoded = encode_effect(&effect, 0).unwrap();
    // 13 bytes for the opcode, 12 per bulk at this decimal width.
    assert_eq!(encoded.len(), MAX_PAYLOAD_BYTES);
    assert_eq!(decode_effect(&encoded, 0).unwrap(), effect);
    let bytes = encode_record(1, 0, prologue().checksum(), &effect).unwrap();
    assert_eq!(bytes.len(), MAX_RECORD_BYTES);
    assert_eq!(decode_record(&bytes).unwrap().effect, effect);
    let over = vec![1; 1024 * 1024 - 36];
    assert_eq!(
        encode_effect(
            &Effect::Set {
                key: &max,
                value: &over
            },
            0
        ),
        Err(CodecError::Length)
    );
    assert_eq!(
        encode_effect(
            &Effect::Set {
                key: &vec![0; 1024 * 1024 + 1],
                value: b""
            },
            0
        ),
        Err(CodecError::Length)
    );

    let keys: Vec<[u8; 1]> = (0..64).map(|n| [n]).collect();
    let mut batch: Vec<&[u8]> = keys.iter().map(|k| k.as_slice()).collect();
    assert!(encode_effect(&Effect::Del(batch.clone()), 0).is_err());
    batch.pop();
    let effect = Effect::Del(batch);
    assert_eq!(
        decode_effect(&encode_effect(&effect, 0).unwrap(), 0).unwrap(),
        effect
    );
    assert!(encode_effect(&Effect::Del(vec![]), 0).is_err());
    assert!(encode_effect(&Effect::Del(vec![b"", b""]), 0).is_err());
    assert!(encode_effect(&Effect::Del(vec![b"x", b"x"]), 0).is_err());
    let effect = Effect::Del(vec![b"A", b"a", b"\0\r\n\xff", b""]);
    assert_eq!(
        decode_effect(&encode_effect(&effect, 0).unwrap(), 0).unwrap(),
        effect
    );
}

#[test]
fn deadline_arithmetic_and_canonical_decimal() {
    for (time, deadline) in [
        (0, 1000),
        (807, i64::MAX),
        (i64::MAX as u64 - 1000, i64::MAX),
    ] {
        let effect = Effect::PexpireAt { key: b"", deadline };
        assert_eq!(
            decode_effect(&encode_effect(&effect, time).unwrap(), time).unwrap(),
            effect
        );
    }
    for (time, deadline) in [
        (0, -1),
        (0, 0),
        (0, 999),
        (1, 1000),
        (1000, 1000),
        (1001, 1000),
        (u64::MAX, i64::MAX),
    ] {
        assert_eq!(
            encode_effect(&Effect::PexpireAt { key: b"", deadline }, time),
            Err(CodecError::Timestamp)
        );
    }
    for d in [
        "0",
        "0001000",
        "+1000",
        "-1000",
        "1001",
        "999",
        "9223372036854775808",
        "1000 ",
        "1e03",
        "",
    ] {
        let payload = format!("*3\r\n$9\r\nPEXPIREAT\r\n$0\r\n\r\n${}\r\n{d}\r\n", d.len());
        assert!(decode_effect(payload.as_bytes(), 0).is_err(), "{d}");
    }
}

#[test]
fn rejects_checksum_valid_noncanonical_effects() {
    let invalid: &[&[u8]] = &[
        b"*03\r\n$3\r\nSET\r\n$0\r\n\r\n$0\r\n\r\n",
        b"*3\r\n$03\r\nSET\r\n$0\r\n\r\n$0\r\n\r\n",
        b"*3\r\n$3\r\nset\r\n$0\r\n\r\n$0\r\n\r\n",
        b"*3\r\n$3\r\nGET\r\n$0\r\n\r\n$0\r\n\r\n",
        b"*2\r\n$3\r\nSET\r\n$0\r\n\r\n",
        b"*1\r\n$3\r\nDEL\r\n",
        b"*0\r\n",
        b"*65\r\n",
        b"*3\r\n$3\r\nDEL\r\n$1\r\nx\r\n$1\r\nx\r\n",
        b"*2\r\n$3\r\nDEL\r\n$-1\r\n",
        b"*2\r\n$3\r\nDEL\r\n*0\r\n",
        b"*2\r\n$3\r\nDEL\r\n$1048577\r\n",
        b"*2\r\n$3\r\nDEL\r\n$0000000000000000000000000000000000\r\n",
        b"*2\r\n$3\r\nDEL\r\n$0\n\r\n",
        b"*2\r\n$3\r\nDEL\r\n$0\r\n\rX",
        b"*2\r\n$3\r\nDEL\r\n$0\r\n\r\n*0\r\n",
        b"*2\r\n$3\r\nDEL\r\n$0\r\n\r\n!",
        b"*3\r\n$6\r\nEXPIRE\r\n$0\r\n\r\n$1\r\n1\r\n",
    ];
    for payload in invalid {
        assert!(decode_effect(payload, 0).is_err());
        let mut log = prologue().encode().to_vec();
        append_raw(&mut log, 1, 0, prologue().checksum(), payload);
        assert!(scan(&log, metadata(0)).is_err(), "{payload:?}");
    }
}

#[test]
fn every_single_bit_flip_in_fixed_structures_and_records_fails() {
    let p = hex(GOLDEN_PROLOGUE);
    let m = hex(GOLDEN_METADATA);
    let r = hex(GOLDEN_SET);
    for bit in 0..p.len() * 8 {
        let mut changed = p.clone();
        changed[bit / 8] ^= 1 << (bit % 8);
        assert!(Prologue::decode(&changed).is_err());
    }
    for bit in 0..m.len() * 8 {
        let mut changed = m.clone();
        changed[bit / 8] ^= 1 << (bit % 8);
        assert!(Metadata::decode(&changed).is_err());
    }
    for bit in 0..r.len() * 8 {
        let mut changed = r.clone();
        changed[bit / 8] ^= 1 << (bit % 8);
        assert!(decode_record(&changed).is_err(), "bit {bit}");
    }
}

#[test]
fn fixed_length_version_and_header_bounds_even_with_correct_crc() {
    let mut p = hex(GOLDEN_PROLOGUE);
    let m = hex(GOLDEN_METADATA);
    for cut in 0..p.len() {
        assert!(Prologue::decode(&p[..cut]).is_err());
    }
    for cut in 0..m.len() {
        assert!(Metadata::decode(&m[..cut]).is_err());
    }
    let mut extended = m.clone();
    extended.push(0);
    assert!(Metadata::decode(&extended).is_err());
    p[3] = b'2';
    refresh_crc(&mut p);
    assert_eq!(Prologue::decode(&p), Err(CodecError::Magic));
    let mut m = m;
    m[3] = b'2';
    refresh_crc(&mut m);
    assert_eq!(Metadata::decode(&m), Err(CodecError::Magic));
    let mut header = hex(GOLDEN_SET)[..HEADER_BYTES].to_vec();
    for n in [0, MAX_PAYLOAD_BYTES as u32 + 1, u32::MAX] {
        header[20..24].copy_from_slice(&n.to_be_bytes());
        refresh_crc(&mut header);
        assert_eq!(RecordHeader::decode(&header), Err(CodecError::Length));
    }
    header[20..24].copy_from_slice(&1u32.to_be_bytes());
    header[4..12].fill(0);
    refresh_crc(&mut header);
    assert_eq!(RecordHeader::decode(&header), Err(CodecError::Sequence));
    header[3] = b'2';
    refresh_crc(&mut header);
    assert_eq!(RecordHeader::decode(&header), Err(CodecError::Magic));
}

#[test]
fn all_truncations_of_a_valid_suffix_are_classified() {
    let log = golden_log();
    for cut in 0..24 {
        assert!(scan(&log[..cut], metadata(3000)).is_err());
    }
    for (seq, start, end) in [(0, 24, 90), (1, 90, 164), (2, 164, 228)] {
        for cut in start..end {
            let report = scan(&log[..cut], metadata(3000)).unwrap();
            assert_eq!(report.prefix.sequence, seq);
            assert_eq!(report.prefix.end_offset, start as u64);
            assert_eq!(
                report.tail,
                if cut == start {
                    Tail::Clean
                } else {
                    Tail::PossibleIncomplete {
                        bytes: (cut - start) as u64,
                    }
                },
                "cut {cut}"
            );
        }
    }
    assert_eq!(scan(&log, metadata(3000)).unwrap().tail, Tail::Clean);
}

#[test]
fn valid_payload_prefixes_at_decimal_boundaries() {
    // Every byte cut for small keys, changing both count and length widths.
    for n in [0, 1, 9, 10, 99, 100, 999, 1000] {
        let key = vec![b'x'; n];
        for effect in [
            Effect::Set {
                key: &key,
                value: b"",
            },
            Effect::PexpireAt {
                key: &key,
                deadline: 9223372036854775000,
            },
        ] {
            let bytes = encode_effect(&effect, 0).unwrap();
            for cut in 0..bytes.len() {
                assert_eq!(
                    effect::inspect_payload(&bytes[..cut], bytes.len(), 0).unwrap(),
                    None,
                    "key {n} cut {cut}"
                );
            }
        }
    }
    let keys: Vec<[u8; 1]> = (0..62).map(|n| [n]).collect();
    for n in [1, 2, 8, 9, 10, 62] {
        let mut keys: Vec<&[u8]> = keys[..n].iter().map(|k| k.as_slice()).collect();
        keys.push(b"");
        let bytes = encode_effect(&Effect::Del(keys), 0).unwrap();
        for cut in 0..bytes.len() {
            assert_eq!(
                effect::inspect_payload(&bytes[..cut], bytes.len(), 0).unwrap(),
                None
            );
        }
    }
}

#[test]
fn malformed_partial_headers_and_trailers_are_corrupt() {
    let log = golden_log();
    // Only mutate bytes whose value is fixed by previously validated data.
    for pos in [24, 27, 28, 35, 44, 48, 51, 52, 55, 86, 87, 88] {
        let mut cut = log[..pos + 1].to_vec();
        cut[pos] ^= 0x80;
        assert!(scan(&cut, metadata(3000)).is_err(), "partial byte {pos}");
    }
    // A time prefix entirely above the saved floor.
    let mut cut = log[..37].to_vec();
    cut[36] = 1;
    assert_eq!(
        scan(&cut, metadata(3000)).unwrap_err().kind,
        CodecError::Timestamp
    );
    // Header CRC is correct, but the declared size cannot hold any effect.
    let mut cut = log[..24 + HEADER_BYTES].to_vec();
    cut[44..48].copy_from_slice(&1u32.to_be_bytes());
    refresh_crc(&mut cut[24..]);
    assert!(scan(&cut, metadata(3000)).is_err());
}

#[test]
fn impossible_partial_payloads_are_corruption() {
    let cases: &[(&[u8], usize, u64)] = &[
        (b"!", 100, 0),
        (b"*0", 100, 0),
        (b"*6", 20, 0),
        (b"*2\r\n$3\r\nDE!", 40, 0),
        (b"*3\r\n$3\r\nSET\r\n$01", 40, 0),
        (b"*3\r\n$3\r\nSET\r\n$1048577", MAX_PAYLOAD_BYTES, 0),
        (b"*3\r\n$3\r\nSET\r\n$10\r\n", 30, 0),
        (b"*2\r\n$3\r\nDEL\r\n$1\r\nx!", 40, 0),
        (b"*2\r\n$3\r\nDEL\r\n$0\r\n\r\n", 20, 0),
        (b"*3\r\n$3\r\nDEL\r\n$0\r\n\r\n$", 25, 0),
        (b"*3\r\n$3\r\nDEL\r\n$1\r\nx\r\n$1\r\nx", 27, 0),
        (b"*3\r\n$9\r\nPEXPIREAT\r\n$0\r\n\r\n$4\r\n9", 35, 9000),
        (b"*3\r\n$9\r\nPEXPIREAT\r\n$0\r\n\r\n$4\r\n1001", 35, 0),
        (b"*3\r\n$9\r\nPEXPIREAT\r\n", 40, u64::MAX),
    ];
    for &(partial, declared, time) in cases {
        assert!(partial.len() < declared);
        assert!(
            effect::inspect_payload(partial, declared, time).is_err(),
            "{partial:?}"
        );
        let mut log = prologue().encode().to_vec();
        let header = RecordHeader {
            sequence: 1,
            time,
            payload_len: declared as u32,
            predecessor_crc: prologue().checksum(),
        };
        log.extend_from_slice(&header.encode().unwrap());
        log.extend_from_slice(partial);
        assert!(scan(&log, metadata(time)).is_err());
    }
}

#[test]
fn synchronization_marker_must_match_exact_boundary() {
    let log = golden_log();
    let m = Metadata {
        synchronized_sequence: 1,
        synchronized_end: 90,
        synchronized_crc: 0x011d1766,
        ..metadata(3000)
    };
    for cut in 24..90 {
        assert_eq!(
            scan(&log[..cut], m).unwrap_err().kind,
            CodecError::SynchronizedPrefix
        );
    }
    for cut in 90..=log.len() {
        assert!(scan(&log[..cut], m).is_ok());
    }
    for bad in [
        Metadata {
            synchronized_end: 89,
            ..m
        },
        Metadata {
            synchronized_end: 91,
            ..m
        },
        Metadata {
            synchronized_sequence: 2,
            ..m
        },
        Metadata {
            synchronized_crc: 0,
            ..m
        },
        Metadata {
            database_id: [42; 16],
            ..m
        },
        Metadata {
            synchronized_crc: 0,
            ..metadata(3000)
        },
    ] {
        assert!(scan(&log, bad).is_err());
    }
    for end in [0, 23, MAX_FILE_OFFSET + 1] {
        assert_eq!(
            Metadata {
                synchronized_end: end,
                ..m
            }
            .encode(),
            Err(CodecError::Offset)
        );
    }
    assert_eq!(
        Metadata {
            synchronized_sequence: 0,
            ..m
        }
        .encode(),
        Err(CodecError::Offset)
    );
}

#[test]
fn order_time_and_chain_fail_even_with_valid_checksums() {
    let log = golden_log();
    let first = &log[24..90];
    let second = &log[90..164];
    let third = &log[164..];
    for suffix in [
        [first, first].concat(),
        [second, first].concat(),
        [first, third].concat(),
        [first, second, first].concat(),
    ] {
        let mut changed = prologue().encode().to_vec();
        changed.extend_from_slice(&suffix);
        assert!(scan(&changed, metadata(3000)).is_err());
    }
    let payload = b"*2\r\n$3\r\nDEL\r\n$0\r\n\r\n";
    for (sequence, time, predecessor, error) in [
        (3, 999, 0xce461212, CodecError::Timestamp),
        (3, 3001, 0xce461212, CodecError::Timestamp),
        (3, 1000, 0, CodecError::Predecessor),
        (4, 1000, 0xce461212, CodecError::Sequence),
    ] {
        let mut changed = log[..164].to_vec();
        append_raw(&mut changed, sequence, time, predecessor, payload);
        let err = scan(&changed, metadata(3000)).unwrap_err();
        assert_eq!(err.kind, error);
        assert_eq!(err.last_valid.unwrap().end_offset, 164);
    }
}

#[test]
fn never_resynchronizes_past_corrupt_interior_or_final_record() {
    let log = golden_log();
    for pos in [56, 90 + 32, 164 + 32, 227] {
        let mut changed = log.clone();
        changed[pos] ^= 1;
        let err = scan(&changed, metadata(3000)).unwrap_err();
        assert_eq!(err.kind, CodecError::Checksum);
        assert_eq!(
            err.last_valid.unwrap().end_offset,
            if pos < 90 {
                24
            } else if pos < 164 {
                90
            } else {
                164
            }
        );
    }
    let mut extra = log.clone();
    extra.extend_from_slice(b"junk");
    assert!(scan(&extra, metadata(3000)).is_err());
}

struct Fragmented<'a> {
    bytes: &'a [u8],
    max: usize,
    interrupt: bool,
    read: usize,
    fail_at: Option<usize>,
}

impl Read for Fragmented<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        self.interrupt = !self.interrupt;
        if self.interrupt {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.fail_at == Some(self.read) {
            return Err(io::ErrorKind::Other.into());
        }
        let max = output.len().min(self.max);
        let n = self.bytes.read(&mut output[..max])?;
        self.read += n;
        Ok(n)
    }
}

#[test]
fn streaming_short_reads_interruptions_and_extent_changes() {
    let log = golden_log();
    let m = hex(GOLDEN_METADATA);
    for max in [1, 2, 7, 32, 1024] {
        let reader = Fragmented {
            bytes: &log,
            max,
            interrupt: false,
            read: 0,
            fail_at: None,
        };
        assert_eq!(
            validate_prefix(reader, log.len() as u64, &m).unwrap().tail,
            Tail::Clean
        );
    }
    let m = metadata(3000).encode().unwrap();
    for extent in [23, 24, 89, 227, 229, MAX_FILE_OFFSET + 1] {
        assert_eq!(
            validate_prefix(log.as_slice(), extent, &m)
                .unwrap_err()
                .kind,
            CodecError::Extent
        );
    }
    for at in [0, 24, 57, 90, 163, 227, 228] {
        let reader = Fragmented {
            bytes: &log,
            max: 1,
            interrupt: false,
            read: 0,
            fail_at: Some(at),
        };
        assert_eq!(
            validate_prefix(reader, log.len() as u64, &m)
                .unwrap_err()
                .kind,
            CodecError::Io(io::ErrorKind::Other)
        );
    }
}

#[test]
fn streaming_many_records_keeps_only_final_boundary() {
    let mut log = prologue().encode().to_vec();
    let mut crc = prologue().checksum();
    for sequence in 1..=2000 {
        let record = encode_record(
            sequence,
            sequence,
            crc,
            &Effect::Set {
                key: b"",
                value: b"",
            },
        )
        .unwrap();
        crc = u32::from_be_bytes(record[record.len() - 4..].try_into().unwrap());
        log.extend_from_slice(&record);
    }
    let report = scan(&log, metadata(2000)).unwrap();
    assert_eq!(
        report.prefix,
        Prefix {
            sequence: 2000,
            time: 2000,
            end_offset: log.len() as u64,
            checksum: crc
        }
    );
    assert_eq!(report.tail, Tail::Clean);
}

#[test]
fn partial_bulk_length_feasibility_matches_small_exhaustive_oracle() {
    // Generate every ordinary two-bulk size up to this small budget with
    // an independent RESP string formatter. For an unfinished numeric
    // header, compare exact-length completion against enumeration.
    for (opcode, distinct) in [("SET", false), ("DEL", true)] {
        let fixed = format!("*3\r\n$3\r\n{opcode}\r\n");
        let candidates: Vec<_> = (0..=50)
            .flat_map(|first| {
                (0..=50)
                    .filter(move |&second| !distinct || first != 0 || second != 0)
                    .map(move |second| (format!("${first}\r\n"), first, second))
            })
            .map(|(header, first, second)| {
                let size = fixed.len()
                    + header.len()
                    + first
                    + 2
                    + format!("${second}\r\n").len()
                    + second
                    + 2;
                (header, size)
            })
            .collect();
        for partial in [
            "", "$", "$0", "$1", "$2", "$9", "$10", "$01", "$1\r", "$50\r",
        ] {
            let input = format!("{fixed}{partial}");
            for len in input.len() + 1..=60 {
                let expected = candidates
                    .iter()
                    .any(|(header, size)| *size == len && header.starts_with(partial));
                assert_eq!(
                    effect::inspect_payload(input.as_bytes(), len, 0).is_ok(),
                    expected,
                    "{opcode} {partial:?} {len}"
                );
            }
        }
    }
}

#[test]
fn incomplete_maximum_record_and_crc_valid_impossible_metadata() {
    let key = vec![0; 1024 * 1024];
    let value = vec![0xff; 1024 * 1024 - 37];
    let record = encode_record(
        1,
        0,
        prologue().checksum(),
        &Effect::Set {
            key: &key,
            value: &value,
        },
    )
    .unwrap();
    let mut log = prologue().encode().to_vec();
    log.extend_from_slice(&record);
    for cut in [
        24 + HEADER_BYTES,
        24 + HEADER_BYTES + 16,
        24 + HEADER_BYTES + key.len(),
        log.len() - 5,
        log.len() - 4,
        log.len() - 1,
    ] {
        assert_eq!(
            scan(&log[..cut], metadata(0)).unwrap().tail,
            Tail::PossibleIncomplete {
                bytes: (cut - 24) as u64
            }
        );
    }
    assert_eq!(scan(&log, metadata(0)).unwrap().tail, Tail::Clean);
    let mut m = metadata(0).encode().unwrap();
    m[28..36].copy_from_slice(&u64::MAX.to_be_bytes());
    m[36..44].copy_from_slice(&MAX_FILE_OFFSET.to_be_bytes());
    refresh_crc(&mut m);
    assert_eq!(Metadata::decode(&m), Err(CodecError::SynchronizedPrefix));
    m[28..36].copy_from_slice(&1u64.to_be_bytes());
    refresh_crc(&mut m);
    assert_eq!(Metadata::decode(&m), Err(CodecError::SynchronizedPrefix));
}

#[test]
fn incomplete_second_header_cannot_reverse_historical_time() {
    let golden = golden_log();
    let mut log = golden[..164].to_vec();
    let header = RecordHeader {
        sequence: 3,
        time: 999,
        payload_len: 19,
        predecessor_crc: 0xce461212,
    }
    .encode()
    .unwrap();
    log.extend_from_slice(&header[..20]);
    assert_eq!(
        scan(&log, metadata(3000)).unwrap_err().kind,
        CodecError::Timestamp
    );
}

mod versioned;
