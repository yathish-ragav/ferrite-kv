use std::io::Write;

use super::*;

const V2: Format = Format::V2;

// Independent bit-at-a-time CRC-32C and big-endian packing, using the
// same database ID as the frozen M4 fixtures.
const PROLOGUE: &str = "464b4132000102030405060708090a0b0c0d0e0ff94e6b2f";
const SET: &str = "464b5232000000000000000100000000000000000000001ef94e6b2f42e084762a330d0a24330d0a5345540d0a24330d0a6100ff0d0a24320d0a0d0a0d0af2a58a1f";
const EXPIRE: &str = "464b5232000000000000000200000000000003e800000026f2a58a1f3df93a0d2a330d0a24390d0a5045585049524541540d0a24330d0a6100ff0d0a24340d0a333030300d0a2ea32271";
const DEL: &str = "464b523200000000000000030000000000000bb80000001c2ea322713996d2a22a330d0a24330d0a44454c0d0a24330d0a6100ff0d0a24300d0a0d0a141126fa";
const EVICTSET: &str = "464b523200000000000000040000000000000bb800000027141126facd2369b12a340d0a24380d0a45564943545345540d0a24310d0a610d0a24310d0a620d0a24310d0a630d0a98be5783";
const METADATA: &str = "464b4d32000102030405060708090a0b0c0d0e0f0000000000000bb80000000000000004000000000000012f98be5783bb8c7784";

fn v2_log() -> Vec<u8> {
    [PROLOGUE, SET, EXPIRE, DEL, EVICTSET]
        .into_iter()
        .flat_map(hex)
        .collect()
}

fn initial(floor: u64) -> Metadata {
    Metadata {
        floor,
        ..Metadata::initial_versioned(V2, prologue())
    }
}

fn scan_v2(log: &[u8], m: Metadata) -> Result<PrefixReport, PrefixError> {
    validate_prefix_versioned(V2, log, log.len() as u64, &m.encode_versioned(V2).unwrap())
}

fn inspect(input: &[u8], len: usize) -> Result<Option<VersionedEffect<'_>>, CodecError> {
    effect::inspect_payload_versioned(V2, input, len, 0)
}

// Independent RESP construction for invalid and valid fixtures.
fn composite(args: &[&[u8]]) -> Vec<u8> {
    let mut payload = format!("*{}\r\n$8\r\nEVICTSET\r\n", args.len() + 1).into_bytes();
    for arg in args {
        write!(payload, "${}\r\n", arg.len()).unwrap();
        payload.extend_from_slice(arg);
        payload.extend_from_slice(b"\r\n");
    }
    payload
}

fn raw_v2(header: RecordHeader, payload: &[u8]) -> Vec<u8> {
    let mut bytes = header.encode_versioned(V2).unwrap().to_vec();
    bytes.extend_from_slice(payload);
    bytes.extend_from_slice(&crc32c(&bytes).to_be_bytes());
    bytes
}

fn header(len: usize) -> RecordHeader {
    RecordHeader {
        sequence: 1,
        time: 0,
        payload_len: len as u32,
        predecessor_crc: prologue().checksum_versioned(V2),
    }
}

#[test]
fn explicit_formats_match_independent_golden_fixtures() {
    for (format, prologue_fixture, records, metadata_fixture) in [
        (
            Format::V1,
            GOLDEN_PROLOGUE,
            [GOLDEN_SET, GOLDEN_EXPIRE, GOLDEN_DEL],
            GOLDEN_METADATA,
        ),
        (V2, PROLOGUE, [SET, EXPIRE, DEL], METADATA),
    ] {
        let p = prologue();
        assert_eq!(p.encode_versioned(format).as_slice(), hex(prologue_fixture));
        assert_eq!(
            Prologue::decode_versioned(format, &hex(prologue_fixture)).unwrap(),
            p
        );
        let mut crc = p.checksum_versioned(format);
        let mut offset = PROLOGUE_BYTES;
        let effects = [
            (
                0,
                Effect::Set {
                    key: b"a\0\xff",
                    value: b"\r\n",
                },
            ),
            (
                1000,
                Effect::PexpireAt {
                    key: b"a\0\xff",
                    deadline: 3000,
                },
            ),
            (3000, Effect::Del(vec![b"a\0\xff", b""])),
        ];
        for (i, ((time, effect), fixture)) in effects.into_iter().zip(records).enumerate() {
            let effect = VersionedEffect::Legacy(effect);
            let bytes = hex(fixture);
            assert_eq!(
                encode_record_versioned(format, i as u64 + 1, time, crc, &effect).unwrap(),
                bytes
            );
            let record = decode_record_versioned(format, &bytes).unwrap();
            assert_eq!(record.format, format);
            assert_eq!(record.effect, effect);
            assert_eq!(
                record.header.encode_versioned(format).unwrap().as_slice(),
                &bytes[..HEADER_BYTES]
            );
            assert_eq!(
                encode_effect_versioned(format, &effect, time).unwrap(),
                bytes[HEADER_BYTES..bytes.len() - 4]
            );
            crc = record.checksum;
            offset += bytes.len();
        }
        let mut sequence = 3;
        if format == V2 {
            let effect = VersionedEffect::EvictSet {
                victims: vec![b"a"],
                key: b"b",
                value: b"c",
            };
            let bytes = hex(EVICTSET);
            assert_eq!(
                encode_record_versioned(format, 4, 3000, crc, &effect).unwrap(),
                bytes
            );
            let record = decode_record_versioned(format, &bytes).unwrap();
            assert_eq!(record.effect, effect);
            assert_eq!(record.header.payload_len, 39);
            crc = record.checksum;
            offset += bytes.len();
            sequence = 4;
        }
        let m = Metadata {
            database_id: p.database_id,
            floor: 3000,
            synchronized_sequence: sequence,
            synchronized_end: offset as u64,
            synchronized_crc: crc,
        };
        assert_eq!(
            m.encode_versioned(format).unwrap().as_slice(),
            hex(metadata_fixture)
        );
        assert_eq!(
            Metadata::decode_versioned(format, &hex(metadata_fixture)).unwrap(),
            m
        );
        let log = if format == V2 { v2_log() } else { golden_log() };
        assert_eq!(
            validate_prefix_versioned(
                format,
                log.as_slice(),
                offset as u64,
                &hex(metadata_fixture)
            )
            .unwrap()
            .prefix
            .checksum,
            crc
        );
    }
}

#[test]
fn all_victim_counts_binary_values_and_every_truncation() {
    let keys: Vec<_> = (0..16).map(|n| [n, 0xff, b'\r', b'\n']).collect();
    for n in 1..=16 {
        let victims: Vec<_> = keys[..n].iter().map(|key| key.as_slice()).collect();
        for value in [b"".as_slice(), victims[0], b"\0\xff"] {
            let effect = VersionedEffect::EvictSet {
                victims: victims.clone(),
                key: b"",
                value,
            };
            let payload = encode_effect_versioned(V2, &effect, 0).unwrap();
            let mut args = victims.clone();
            args.extend([b"".as_slice(), value]);
            assert_eq!(payload, composite(&args));
            assert_eq!(decode_effect_versioned(V2, &payload, 0).unwrap(), effect);
            assert!(decode_effect(&payload, 0).is_err());
            let record =
                encode_record_versioned(V2, 1, 0, prologue().checksum_versioned(V2), &effect)
                    .unwrap();
            let mut log = hex(PROLOGUE);
            log.extend(&record);
            for cut in PROLOGUE_BYTES..log.len() {
                let report = scan_v2(&log[..cut], initial(0)).unwrap();
                assert_eq!(report.prefix.sequence, 0);
                assert_eq!(
                    report.tail,
                    if cut == PROLOGUE_BYTES {
                        Tail::Clean
                    } else {
                        Tail::PossibleIncomplete {
                            bytes: (cut - PROLOGUE_BYTES) as u64,
                        }
                    }
                );
            }
            assert_eq!(scan_v2(&log, initial(0)).unwrap().prefix.sequence, 1);
        }
    }
    let effect = VersionedEffect::EvictSet {
        victims: vec![b""],
        key: b"target",
        value: b"target",
    };
    assert_eq!(
        decode_effect_versioned(V2, &encode_effect_versioned(V2, &effect, 0).unwrap(), 0).unwrap(),
        effect
    );
    assert_eq!(
        encode_effect_versioned(Format::V1, &effect, 0),
        Err(CodecError::Effect)
    );
    assert_eq!(
        encode_record_versioned(Format::V1, 1, 0, 0, &effect),
        Err(CodecError::Effect)
    );
}

#[test]
fn invalid_shapes_and_crc_valid_malformed_payloads() {
    let keys: Vec<_> = (0..17).map(|n| [n]).collect();
    let too_many: Vec<_> = keys.iter().map(|key| key.as_slice()).collect();
    for (victims, key) in [
        (vec![], b"target".as_slice()),
        (too_many, b"target".as_slice()),
        (vec![b"a".as_slice(), b"a"], b"target".as_slice()),
        (vec![b"a".as_slice()], b"a".as_slice()),
        (vec![b"".as_slice(), b""], b"target".as_slice()),
        (vec![b"".as_slice()], b"".as_slice()),
    ] {
        let mut args = victims.clone();
        args.extend([key, b"value"]);
        let payload = composite(&args);
        assert_eq!(
            encode_effect_versioned(
                V2,
                &VersionedEffect::EvictSet {
                    victims,
                    key,
                    value: b"value"
                },
                0
            ),
            Err(CodecError::Effect)
        );
        assert!(decode_effect_versioned(V2, &payload, 0).is_err());
        let mut log = hex(PROLOGUE);
        log.extend(raw_v2(header(payload.len()), &payload));
        assert_eq!(
            scan_v2(&log, initial(0)).unwrap_err().kind,
            CodecError::Effect
        );
    }
    let malformed: &[&[u8]] = &[
        b"*04\r\n$8\r\nEVICTSET\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        b"*4\r\n$8\r\nevictset\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        b"*4\r\n$8\r\nEVICTSET\r\n$01\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        b"*4\r\n$8\r\nEVICTSET\r\n$+1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        b"*4\r\n$8\r\nEVICTSET\r\n$-1\r\n$1\r\nb\r\n$1\r\nc\r\n",
        b"*4\r\n$8\r\nEVICTSET\r\n*1\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\n",
        b"*4\r\n$8\r\nEVICTSET\r\n$1\r\na\n\n$1\r\nb\r\n$1\r\nc\r\n",
        b"*4\r\n$8\r\nEVICTSET\r\n$1\r\na\r\n$1\r\nb\r\n$1\r\nc\r\nX",
    ];
    for payload in malformed {
        let mut log = hex(PROLOGUE);
        log.extend(raw_v2(header(payload.len()), payload));
        assert_eq!(
            scan_v2(&log, initial(0)).unwrap_err().kind,
            CodecError::Effect
        );
    }
    let request = crate::protocol::Request::new(
        [b"EVICTSET".as_slice(), b"a", b"b", b"c"]
            .into_iter()
            .map(bytes::Bytes::copy_from_slice)
            .collect(),
    );
    assert!(crate::command::Command::parse(request).is_err());
}

#[test]
fn exact_bulk_payload_and_record_limits() {
    let max = vec![0xff; 1_048_576];
    // Fixed prefix 18, one single-byte bulk 7, two 7-digit bulk headers
    // and terminators 24. The two large data lengths spend the rest.
    let large = vec![b'x'; 1_048_576 - 49];
    for (victim, key, value) in [
        (max.as_slice(), b"a".as_slice(), large.as_slice()),
        (b"a", &max, &large),
        (b"a", &large, &max),
    ] {
        let effect = VersionedEffect::EvictSet {
            victims: vec![victim],
            key,
            value,
        };
        let payload = encode_effect_versioned(V2, &effect, 0).unwrap();
        assert_eq!(payload.len(), MAX_PAYLOAD_BYTES);
        assert_eq!(decode_effect_versioned(V2, &payload, 0).unwrap(), effect);
        let record =
            encode_record_versioned(V2, 1, 0, prologue().checksum_versioned(V2), &effect).unwrap();
        assert_eq!(record.len(), MAX_RECORD_BYTES);
        assert_eq!(decode_record_versioned(V2, &record).unwrap().effect, effect);
        for cut in [0, 18, 19, 25, payload.len() - 2, payload.len() - 1] {
            assert_eq!(inspect(&payload[..cut], payload.len()).unwrap(), None);
        }
    }
    let over_bulk = vec![0; max.len() + 1];
    let over_payload = vec![1; large.len() + 1];
    for args in [
        [over_bulk.as_slice(), b"a", b""],
        [b"a", &over_bulk, b""],
        [b"a", b"b", &over_bulk],
        [b"a", &max, &over_payload],
    ] {
        let [victim, key, value] = args;
        assert_eq!(
            encode_effect_versioned(
                V2,
                &VersionedEffect::EvictSet {
                    victims: vec![victim],
                    key,
                    value
                },
                0
            ),
            Err(CodecError::Length)
        );
        assert!(decode_effect_versioned(V2, &composite(&args), 0).is_err());
    }
}

#[test]
fn decimal_boundaries_and_known_partial_duplicates() {
    for n in [0, 1, 9, 10, 99, 100, 999, 1000] {
        let data = vec![b'x'; n];
        let payload = composite(&[&data, b"key", &data]);
        for cut in 0..payload.len() {
            assert_eq!(inspect(&payload[..cut], payload.len()).unwrap(), None);
        }
    }
    for args in [
        [b"\0\xff".as_slice(), b"\0\xff", b"value"],
        [b"".as_slice(), b"", b"value"],
    ] {
        let payload = composite(&args);
        let target_end = payload.len() - 11; // final $5 bulk occupies 11 bytes
        for cut in target_end - 2..=target_end {
            assert_eq!(
                inspect(&payload[..cut], payload.len()),
                Err(CodecError::Effect)
            );
        }
    }
    // Reject the same duplicate at the structural scan boundary before
    // any record checksum is available, including duplicates among victims.
    for args in [
        vec![b"ab".as_slice(), b"ab", b"value"],
        vec![b"ab".as_slice(), b"ab", b"target", b"value"],
    ] {
        let payload = composite(&args);
        let duplicate_end = 34;
        // Fixed prefix is 18 bytes; each $2 bulk is 8 bytes.
        for cut in duplicate_end - 2..=duplicate_end {
            let mut partial = hex(PROLOGUE);
            partial.extend(header(payload.len()).encode_versioned(V2).unwrap());
            partial.extend(&payload[..cut]);
            assert_eq!(
                scan_v2(&partial, initial(0)).unwrap_err().kind,
                CodecError::Effect
            );
        }
    }
    // One unknown byte still permits a distinct completion.
    let payload = composite(&[b"ab", b"ac", b""]);
    let target_end = payload.len() - 6;
    assert_eq!(
        inspect(&payload[..target_end - 3], payload.len()).unwrap(),
        None
    );
    let mut duplicate = payload.clone();
    duplicate[target_end - 3] = b'b';
    assert!(inspect(&duplicate[..target_end - 2], duplicate.len()).is_err());
}

#[test]
fn mixed_unknown_versions_and_corrupted_fixed_fields() {
    let log = v2_log();
    let m = initial(3000);
    assert!(validate_prefix(&log[..], log.len() as u64, &hex(METADATA)).is_err());
    assert!(
        validate_prefix_versioned(V2, &log[..], log.len() as u64, &hex(GOLDEN_METADATA)).is_err()
    );
    assert!(scan_v2(&golden_log(), m).is_err());
    for pos in [3, 27, 93, 167, 231] {
        for magic in *b"13" {
            let mut mixed = log.clone();
            mixed[pos] = magic;
            if pos == 3 {
                refresh_crc(&mut mixed[..24]);
            } else {
                refresh_crc(&mut mixed[pos - 3..pos - 3 + HEADER_BYTES]);
                let end = match pos {
                    27 => 90,
                    93 => 164,
                    167 => 228,
                    231 => 303,
                    _ => unreachable!(),
                };
                refresh_crc(&mut mixed[pos - 3..end]);
            }
            assert_eq!(scan_v2(&mixed, m).unwrap_err().kind, CodecError::Magic);
            assert_eq!(
                scan_v2(&mixed[..pos + 1], m).unwrap_err().kind,
                if pos == 3 {
                    CodecError::Extent
                } else {
                    CodecError::Magic
                }
            );
        }
    }
    // The opposite mixed direction is rejected by the legacy scanner,
    // even with a valid v2 header and record CRC.
    let mut mixed_v1 = golden_log();
    mixed_v1.extend(hex(EVICTSET));
    assert_eq!(
        scan(&mixed_v1, metadata(3000)).unwrap_err().kind,
        CodecError::Magic
    );

    let mut wrong_prologue_crc = log.clone();
    wrong_prologue_crc[23] ^= 1;
    assert_eq!(
        scan_v2(&wrong_prologue_crc, m).unwrap_err().kind,
        CodecError::Checksum
    );
    let mut wrong_metadata_crc = hex(METADATA);
    wrong_metadata_crc[51] ^= 1;
    assert_eq!(
        Metadata::decode_versioned(V2, &wrong_metadata_crc),
        Err(CodecError::Checksum)
    );
    let mut unknown_metadata = hex(METADATA);
    unknown_metadata[3] = b'9';
    refresh_crc(&mut unknown_metadata);
    assert_eq!(
        Metadata::decode_versioned(V2, &unknown_metadata),
        Err(CodecError::Magic)
    );
    for (start, end) in [(24, 90), (90, 164), (164, 228), (228, 303)] {
        // Every byte of header CRC and record CRC must be checked even
        // when the stream ends immediately after the corrupted byte.
        for pos in (start + 28..start + 32).chain(end - 4..end) {
            let mut cut = log[..pos + 1].to_vec();
            cut[pos] ^= 1;
            assert_eq!(scan_v2(&cut, m).unwrap_err().kind, CodecError::Checksum);
        }
        for cut in start..end {
            let report = scan_v2(&log[..cut], m).unwrap();
            assert_eq!(report.prefix.end_offset, start as u64);
        }
    }
}

#[test]
fn chain_time_length_and_synchronized_marker_failures() {
    let log = v2_log();
    let m = initial(3000);
    let payload = composite(&[b"a", b"b", b"c"]);
    for (bad, kind) in [
        (
            RecordHeader {
                sequence: 2,
                ..header(payload.len())
            },
            CodecError::Sequence,
        ),
        (
            RecordHeader {
                time: 3001,
                ..header(payload.len())
            },
            CodecError::Timestamp,
        ),
        (
            RecordHeader {
                predecessor_crc: 1,
                ..header(payload.len())
            },
            CodecError::Predecessor,
        ),
    ] {
        let mut raw = hex(PROLOGUE);
        raw.extend(raw_v2(bad, &payload));
        assert_eq!(scan_v2(&raw, m).unwrap_err().kind, kind);
    }
    let mut decreasing = log[..228].to_vec();
    let bad = RecordHeader {
        sequence: 4,
        time: 2999,
        predecessor_crc: 0x141126fa,
        payload_len: payload.len() as u32,
    };
    decreasing.extend(raw_v2(bad, &payload));
    assert_eq!(
        scan_v2(&decreasing, m).unwrap_err().kind,
        CodecError::Timestamp
    );

    for n in [0, MAX_PAYLOAD_BYTES + 1] {
        let mut raw = hex(EVICTSET);
        raw[20..24].copy_from_slice(&(n as u32).to_be_bytes());
        refresh_crc(&mut raw[..HEADER_BYTES]);
        assert_eq!(
            RecordHeader::decode_versioned(V2, &raw[..HEADER_BYTES]),
            Err(CodecError::Length)
        );
    }
    let mut partial = hex(PROLOGUE);
    partial.extend(header(19).encode_versioned(V2).unwrap());
    partial.extend(b"*4");
    assert_eq!(scan_v2(&partial, m).unwrap_err().kind, CodecError::Effect);

    let synchronized = Metadata::decode_versioned(V2, &hex(METADATA)).unwrap();
    for cut in 0..log.len() {
        assert!(scan_v2(&log[..cut], synchronized).is_err());
    }
    for bad in [
        Metadata {
            synchronized_crc: 0,
            ..synchronized
        },
        Metadata {
            synchronized_end: 302,
            ..synchronized
        },
        Metadata {
            synchronized_sequence: 3,
            ..synchronized
        },
        Metadata {
            database_id: [0; 16],
            ..synchronized
        },
    ] {
        assert!(scan_v2(&log, bad).is_err());
    }
    assert!(scan_v2(&log, synchronized).is_ok());
    assert_eq!(
        header(MAX_PAYLOAD_BYTES).end_offset(MAX_FILE_OFFSET - MAX_RECORD_BYTES as u64),
        Ok(MAX_FILE_OFFSET)
    );
    assert_eq!(
        header(MAX_PAYLOAD_BYTES).end_offset(MAX_FILE_OFFSET - MAX_RECORD_BYTES as u64 + 1),
        Err(CodecError::Offset)
    );
    assert!(
        validate_prefix_versioned(V2, log.as_slice(), MAX_FILE_OFFSET + 1, &hex(METADATA)).is_err()
    );
}

struct ShortWriter {
    output: Vec<u8>,
    max: usize,
    interrupt: bool,
    fail_at: Option<usize>,
}

impl Write for ShortWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.interrupt = !self.interrupt;
        if self.interrupt {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.fail_at == Some(self.output.len()) {
            return Ok(0);
        }
        let n = bytes.len().min(self.max);
        self.output.extend_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn fragmented_codec_io_and_extent_agreement() {
    let log = v2_log();
    let m = hex(METADATA);
    let effect = VersionedEffect::EvictSet {
        victims: vec![b"a"],
        key: b"b",
        value: b"c",
    };
    for max in [1, 2, 7, 32, 1024] {
        let reader = Fragmented {
            bytes: &log,
            max,
            interrupt: false,
            read: 0,
            fail_at: None,
        };
        assert_eq!(
            validate_prefix_versioned(V2, reader, log.len() as u64, &m)
                .unwrap()
                .tail,
            Tail::Clean
        );
        let mut writer = ShortWriter {
            output: Vec::new(),
            max,
            interrupt: false,
            fail_at: None,
        };
        write_record_versioned(&mut writer, V2, 4, 3000, 0x141126fa, &effect).unwrap();
        assert_eq!(writer.output, hex(EVICTSET));
    }
    for fail_at in [0, 1, 31, 32, 74] {
        let mut writer = ShortWriter {
            output: Vec::new(),
            max: 1,
            interrupt: false,
            fail_at: Some(fail_at),
        };
        assert_eq!(
            write_record_versioned(&mut writer, V2, 4, 3000, 0x141126fa, &effect)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WriteZero
        );
        assert_eq!(writer.output, hex(EVICTSET)[..fail_at]);
    }
    for at in [0, 24, 56, 228, 302, 303] {
        let reader = Fragmented {
            bytes: &log,
            max: 1,
            interrupt: false,
            read: 0,
            fail_at: Some(at),
        };
        assert_eq!(
            validate_prefix_versioned(V2, reader, log.len() as u64, &m)
                .unwrap_err()
                .kind,
            CodecError::Io(io::ErrorKind::Other)
        );
    }
    for extent in [23, 302, 304] {
        assert!(validate_prefix_versioned(V2, log.as_slice(), extent, &m).is_err());
    }
}

// Independent bounded oracle: enumerate RESP lengths by formatting each
// possible bulk, then build reachable suffix totals via discrete addition.
// No decimal-band interval assumptions are shared with the codec.
fn suffix_totals(keys: usize, empty_used: bool, cap: usize) -> Vec<bool> {
    let sizes: Vec<_> = (0..=cap)
        .map(|n| format!("${n}\r\n").len() + n + 2)
        .collect();
    let mut states = vec![[false; 2]; cap + 1];
    states[0][usize::from(empty_used)] = true;
    for i in 0..=keys {
        let mut next = vec![[false; 2]; cap + 1];
        for (total, state) in states.iter().enumerate() {
            for (empty, reachable) in state.iter().enumerate() {
                if !reachable {
                    continue;
                }
                for (n, size) in sizes.iter().enumerate() {
                    if total + size > cap {
                        break;
                    }
                    if i < keys && n == 0 && empty == 1 {
                        continue;
                    }
                    let used = usize::from(empty == 1 || (i < keys && n == 0));
                    next[total + size][used] = true;
                }
            }
        }
        states = next;
    }
    states
        .into_iter()
        .map(|state| state[0] || state[1])
        .collect()
}

#[test]
fn partial_payload_feasibility_matches_discrete_oracle() {
    const CAP: usize = 150;
    for victims in 1usize..=16 {
        let fixed = format!("*{}\r\n$8\r\nEVICTSET\r\n", victims + 3);
        // Check first, intermediate, target and value arguments, including
        // prefixes where one empty key was already consumed.
        for completed in 0..=victims + 1 {
            for empty_used in [false, true] {
                if empty_used && completed == 0 {
                    continue;
                }
                let mut prefix = fixed.clone();
                for i in 0..completed {
                    if i == 0 && empty_used {
                        prefix.push_str("$0\r\n\r\n");
                    } else {
                        prefix.push_str(&format!("$1\r\n{}\r\n", char::from(b'a' + i as u8)));
                    }
                }
                let is_key = completed <= victims;
                let remaining_keys = (victims + 1).saturating_sub(completed + 1);
                let suffix = if is_key {
                    [
                        suffix_totals(remaining_keys, empty_used, CAP),
                        suffix_totals(remaining_keys, true, CAP),
                    ]
                } else {
                    let mut zero = vec![false; CAP + 1];
                    zero[0] = true;
                    [zero.clone(), zero]
                };
                for partial in [
                    "", "$", "$0", "$1", "$9", "$10", "$99", "$100", "$01", "$1\r", "$9\r\n",
                    "$10\r\n",
                ] {
                    let input = format!("{prefix}{partial}");
                    let mut possible = vec![false; CAP + 1];
                    for n in 0..=CAP {
                        if is_key && empty_used && n == 0 {
                            continue;
                        }
                        let bulk_header = format!("${n}\r\n");
                        if !bulk_header.starts_with(partial) {
                            continue;
                        }
                        let wire = bulk_header.len() + n + 2;
                        for (suffix_size, fits) in
                            suffix[usize::from(is_key && n == 0)].iter().enumerate()
                        {
                            if *fits && wire + suffix_size <= CAP {
                                possible[wire + suffix_size] = true;
                            }
                        }
                    }
                    for (budget, expected) in possible.into_iter().enumerate() {
                        let declared = prefix.len() + budget;
                        if declared < input.len() {
                            continue;
                        }
                        assert_eq!(
                            inspect(input.as_bytes(), declared).is_ok(),
                            expected,
                            "victims {victims}, completed {completed}, empty {empty_used}, {partial:?}, budget {budget}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn partial_key_data_and_value_feasibility_matches_completion_oracle() {
    // The victim is fixed to "ab"; the target length and its first byte
    // are fixed. Enumerate every possible second byte and bounded value
    // length, constructing candidate wire payloads independently.
    let mut completions = Vec::new();
    for last in 0..=u8::MAX {
        let target = [b'a', last];
        if target == *b"ab" {
            continue;
        }
        for value_len in 0..=15 {
            completions.push(composite(&[b"ab", &target, &vec![b'x'; value_len]]));
        }
    }
    let prefix = b"*4\r\n$8\r\nEVICTSET\r\n$2\r\nab\r\n$2\r\na";
    for suffix in [
        b"".as_slice(),
        b"b",
        b"b\r",
        b"c",
        b"c\r",
        b"c\r\n",
        b"c\r\n$1",
        b"c\r\n$1\r\nx",
        b"c\r\n$1\r\nx\r",
        b"c!",
    ] {
        let input = [prefix.as_slice(), suffix].concat();
        for declared in input.len()..=56 {
            let expected = completions
                .iter()
                .any(|candidate| candidate.len() == declared && candidate.starts_with(&input));
            // The oracle varies the entire bounded length range. Its
            // fixed value bytes suffice for the tested prefixes.
            assert_eq!(
                inspect(&input, declared).is_ok(),
                expected,
                "{input:?} {declared}"
            );
        }
    }
}
