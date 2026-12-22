use super::*;
use crate::protocol::robustness::Xorshift64;

const SEED: u64 = 0x9e3779b97f4a7c15;
const NORMAL: DecoderLimits = DecoderLimits {
    max_arguments: 64,
    max_bulk_bytes: 1_048_576,
    max_frame_bytes: 2_097_152,
    max_header_bytes: 32,
};
const PENDING: DecoderLimits = DecoderLimits {
    max_bulk_bytes: 1024,
    max_frame_bytes: 4096,
    ..NORMAL
};
const SMALL: DecoderLimits = DecoderLimits {
    max_arguments: 4,
    max_bulk_bytes: 19,
    max_frame_bytes: 48,
    max_header_bytes: 8,
};

// Counts actual header-loop iterations and payload bytes copied. These
// thread-local counters exist only in test builds, isolated from other tests.
thread_local! {
    static WORK: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

pub(super) fn record_scan() {
    WORK.update(|(scans, copies)| (scans + 1, copies));
}

pub(super) fn record_copy(length: usize) {
    WORK.update(|(scans, copies)| (scans, copies + length));
}

fn measured_decode(
    decoder: &mut Decoder,
    input: &mut BytesMut,
    supplied: usize,
    polls: &mut usize,
) -> Result<Option<Request>, DecodeError> {
    *polls += 1;
    let result = decoder.decode(input);
    let (scans, copies) = WORK.get();
    assert!(scans <= supplied + *polls * decoder.limits.max_header_bytes);
    assert!(copies <= supplied);
    result
}

#[path = "reference.rs"]
mod oracle;
use oracle::reference;

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    requests: Vec<Vec<Vec<u8>>>,
    terminal: bool,
    suffix: Vec<u8>,
}

fn retained(decoder: &Decoder, input: &[u8], limits: DecoderLimits) {
    assert!(decoder.cursor <= input.len());
    assert!(decoder.cursor <= limits.max_frame_bytes);
    assert!(decoder.args.len() <= decoder.expected_arguments);
    assert!(decoder.args.capacity() <= limits.max_arguments.next_power_of_two().max(4));
    let total: usize = decoder.args.iter().map(Bytes::len).sum();
    assert!(total <= decoder.cursor);
    for arg in &decoder.args {
        assert!(arg.len() <= limits.max_bulk_bytes);
        if !arg.is_empty() {
            assert!(arg.is_unique());
            assert!(!input.as_ptr_range().contains(&arg.as_ptr()));
        }
    }
}

fn owned_args(args: Vec<Bytes>, limits: DecoderLimits) -> Vec<Vec<u8>> {
    assert!(args.capacity() <= limits.max_arguments.next_power_of_two().max(4));
    let mut data = Vec::new();
    for arg in args {
        let len = arg.len();
        if len == 0 {
            data.push(Vec::new());
        } else {
            let owned = arg
                .try_into_mut()
                .expect("argument owns its backing allocation");
            assert_eq!(owned.capacity(), len);
            data.push(owned.to_vec());
        }
    }
    data
}

fn stream(wire: &[u8], chunks: &[usize], limits: DecoderLimits) -> Outcome {
    assert_eq!(chunks.iter().sum::<usize>(), wire.len());
    assert!(chunks.len() <= 64);
    WORK.set((0, 0));
    let mut polls = 0;
    let mut decoder = Decoder::new(limits).unwrap();
    let mut input = BytesMut::new();
    let mut consumed = 0;
    let mut supplied = 0;
    let mut requests = Vec::new();
    for chunk in chunks {
        input.extend_from_slice(&wire[supplied..supplied + chunk]);
        supplied += chunk;
        loop {
            let before_capacity = input.capacity();
            let expected = reference(&wire[consumed..supplied], limits);
            match (
                expected,
                measured_decode(&mut decoder, &mut input, supplied, &mut polls),
            ) {
                (Ok(Some((size, expected))), Ok(Some(request))) => {
                    let args = owned_args(request.into_args(), limits);
                    assert_eq!(args, expected);
                    consumed += size;
                    assert_eq!(&input[..], &wire[consumed..supplied]);
                    requests.push(args);
                }
                (Ok(None), Ok(None)) => {
                    assert_eq!(&input[..], &wire[consumed..supplied]);
                    assert_eq!(input.capacity(), before_capacity);
                    retained(&decoder, &input, limits);
                    let snapshot = (
                        decoder.state,
                        decoder.cursor,
                        decoder.expected_arguments,
                        decoder.args.capacity(),
                    );
                    let pointers: Vec<_> = decoder
                        .args
                        .iter()
                        .map(|arg| (arg.as_ptr(), arg.len()))
                        .collect();
                    for _ in 0..3 {
                        assert!(
                            measured_decode(&mut decoder, &mut input, supplied, &mut polls)
                                .unwrap()
                                .is_none()
                        );
                        assert_eq!(&input[..], &wire[consumed..supplied]);
                        assert_eq!(input.capacity(), before_capacity);
                        assert_eq!(
                            snapshot,
                            (
                                decoder.state,
                                decoder.cursor,
                                decoder.expected_arguments,
                                decoder.args.capacity()
                            )
                        );
                        assert_eq!(
                            pointers,
                            decoder
                                .args
                                .iter()
                                .map(|arg| (arg.as_ptr(), arg.len()))
                                .collect::<Vec<_>>()
                        );
                    }
                    break;
                }
                (Err(()), Err(_)) => {
                    assert_eq!(&input[..], &wire[consumed..supplied]);
                    assert_eq!(input.capacity(), before_capacity);
                    retained(&decoder, &input, limits);
                    owned_args(decoder.args, limits);
                    // The decoder's caller owns terminal closure. Do not poll
                    // or deliver a suffix after a framing error.
                    return Outcome {
                        requests,
                        terminal: true,
                        suffix: wire[consumed..].to_vec(),
                    };
                }
                (expected, actual) => panic!(
                    "oracle mismatch at supplied={supplied}, consumed={consumed}: {expected:?} vs {actual:?}"
                ),
            }
        }
    }
    // Inspect actual allocation capacity of retained incomplete arguments
    // after the final poll, once they can be moved out without cloning.
    owned_args(decoder.args, limits);
    Outcome {
        requests,
        terminal: false,
        suffix: wire[consumed..].to_vec(),
    }
}

fn mixed_schedule(len: usize, rng: &mut Xorshift64) -> Vec<usize> {
    let mut left = len;
    let mut chunks = Vec::new();
    while left > 0 && chunks.len() < 63 {
        let count = 1 + rng.below(left.min(97));
        chunks.push(count);
        left -= count;
    }
    chunks.push(left);
    chunks
}

fn valid(rng: &mut Xorshift64) -> Vec<u8> {
    let count = rng.below(9);
    let mut wire = format!("*{:0width$}\r\n", count, width = 1 + rng.below(5)).into_bytes();
    for _ in 0..count {
        let len = rng.below(80);
        wire.extend_from_slice(
            format!("${:0width$}\r\n", len, width = 1 + rng.below(5)).as_bytes(),
        );
        wire.extend(rng.bytes(len));
        wire.extend_from_slice(b"\r\n");
    }
    wire
}

#[test]
fn generated_decoder_v1() {
    let mut rng = Xorshift64(SEED);
    let mut classes = [[0usize; 3]; 2];
    for index in 0..10_000 {
        let limits = if index % 2 == 0 { NORMAL } else { PENDING };
        let mut wire = valid(&mut rng);
        match (index / 2) % 10 {
            0 => {}
            1 => wire.extend(valid(&mut rng)),
            2 => {
                let len = rng.below(wire.len());
                wire.truncate(len);
            }
            3 => {
                let pos = rng.below(wire.len());
                wire[pos] = rng.next() as u8;
            }
            4 => {
                wire.extend_from_slice(b"*1\r\n$-1\r\n");
                wire.extend(valid(&mut rng));
            }
            5 => {
                wire = format!("*1\r\n${}\r\n", limits.max_bulk_bytes + rng.below(3)).into_bytes();
            }
            6 => {
                wire = format!("*{}\r\n", limits.max_arguments + rng.below(3)).into_bytes();
            }
            7 => {
                wire = rng.bytes(32);
            }
            8 => {
                wire = [b"*184467440737095516160\r\n".as_slice(), &wire].concat();
            }
            _ => {
                wire.extend_from_slice(b"*1\r\n$3\r\na\0\xff\r");
            }
        }
        assert!(wire.len() <= 4096);
        let schedule = mixed_schedule(wire.len(), &mut rng);
        let result = std::panic::catch_unwind(|| {
            let complete = stream(&wire, &[wire.len()], limits);
            assert_eq!(complete, stream(&wire, &schedule, limits));
            if wire.len() <= 64 {
                assert_eq!(complete, stream(&wire, &vec![1; wire.len()], limits));
            }
            if complete.terminal {
                2
            } else if complete.suffix.is_empty() {
                0
            } else {
                1
            }
        });
        let class = result.unwrap_or_else(|_| panic!("decoder v1 seed={SEED:#x} index={index} limits={limits:?} chunks={schedule:?} synthetic_wire={wire:?}"));
        classes[index % 2][class] += 1;
    }
    eprintln!(
        "decoder v1 seed={SEED:#x} cases=10000 complete/incomplete/terminal normal={:?} pending={:?}",
        classes[0], classes[1]
    );
    assert!(classes.iter().flatten().all(|count| *count > 0));
}

#[test]
fn decoder_golden_and_limit_edges() {
    for limits in [NORMAL, PENDING, SMALL] {
        for (wire, expected) in [
            (b"*0\r\n".as_slice(), vec![vec![]]),
            (
                b"*02\r\n$00\r\n\r\n$4\r\n\0\xff\r\n\r\n",
                vec![vec![vec![], vec![0, 255, 13, 10]]],
            ),
        ] {
            let actual = stream(wire, &vec![1; wire.len()], limits);
            assert_eq!(actual.requests, expected);
            assert!(!actual.terminal && actual.suffix.is_empty());
        }
        for length in [
            limits.max_header_bytes - 1,
            limits.max_header_bytes,
            limits.max_header_bytes + 1,
        ] {
            let wire = format!("*{}\r\n", "0".repeat(length - 3));
            assert_eq!(
                stream(wire.as_bytes(), &[wire.len()], limits).terminal,
                length > limits.max_header_bytes
            );
            assert_eq!(
                stream(wire.as_bytes(), &vec![1; wire.len()], limits).terminal,
                length > limits.max_header_bytes
            );
        }
        for length in [
            limits.max_header_bytes - 1,
            limits.max_header_bytes,
            limits.max_header_bytes + 1,
        ] {
            let wire = format!("*1\r\n${}\r\n\r\n", "0".repeat(length - 3));
            let complete = stream(wire.as_bytes(), &[wire.len()], limits);
            assert_eq!(complete.terminal, length > limits.max_header_bytes);
            assert_eq!(
                complete,
                stream(wire.as_bytes(), &vec![1; wire.len()], limits)
            );
        }
        for count in [
            limits.max_arguments - 1,
            limits.max_arguments,
            limits.max_arguments + 1,
        ] {
            let wire = format!("*{count}\r\n{}", "$0\r\n\r\n".repeat(count));
            let outcome = stream(wire.as_bytes(), &[wire.len()], limits);
            assert_eq!(outcome.terminal, count > limits.max_arguments);
            if !outcome.terminal {
                assert_eq!(outcome.requests[0].len(), count);
            }
        }
        for len in [
            limits.max_bulk_bytes - 1,
            limits.max_bulk_bytes,
            limits.max_bulk_bytes + 1,
        ] {
            let header = format!("*1\r\n${len}\r\n");
            let mut wire = header.into_bytes();
            if len <= limits.max_bulk_bytes {
                wire.extend(vec![0xff; len]);
                wire.extend_from_slice(b"\r\n");
            }
            assert_eq!(
                stream(&wire, &[wire.len()], limits).terminal,
                len > limits.max_bulk_bytes
            );
        }
        // Multiple bulk values can fill the frame before any one hits its cap.
        for target in [
            limits.max_frame_bytes - 1,
            limits.max_frame_bytes,
            limits.max_frame_bytes + 1,
        ] {
            let count = if limits == SMALL { 2 } else { 4 };
            let mut lengths = vec![target / count - 12; count];
            loop {
                let size = format!("*{count}\r\n").len()
                    + lengths
                        .iter()
                        .map(|n| format!("${n}\r\n").len() + n + 2)
                        .sum::<usize>();
                if size == target {
                    break;
                }
                assert!(size < target);
                lengths[count - 1] += 1;
            }
            let mut wire = format!("*{count}\r\n").into_bytes();
            for len in lengths {
                assert!(len <= limits.max_bulk_bytes);
                wire.extend(format!("${len}\r\n").as_bytes());
                wire.extend(vec![0; len]);
                wire.extend(b"\r\n");
            }
            assert_eq!(wire.len(), target);
            // Large frames followed by the smallest complete suffix.
            wire.extend(b"*0\r\n");
            let outcome = stream(&wire, &[target - 1, 1, 4], limits);
            assert_eq!(outcome, stream(&wire, &[wire.len()], limits));
            assert_eq!(outcome.terminal, target > limits.max_frame_bytes);
            if !outcome.terminal {
                assert_eq!(outcome.requests.len(), 2);
            }
        }
    }
    // Exact errors for isolated violations. Simultaneous violations can
    // produce different diagnostic variants while preserving terminal closure.
    for (wire, expected) in [
        (b"*+1\r\n".as_slice(), DecodeError::InvalidLength),
        (b"*-1\r\n", DecodeError::InvalidLength),
        (b"*184467440737095516160\r\n", DecodeError::LengthOverflow),
        (
            b"*1\r\n$184467440737095516160\r\n",
            DecodeError::LengthOverflow,
        ),
        (b"*1\r\n*0\r\n", DecodeError::UnsupportedFrame),
        (b"*65\r\n", DecodeError::TooManyArguments),
        (b"*1\r\n$1048577\r\n", DecodeError::BulkTooLarge),
        (b"*1\r\n$1\r\nx!", DecodeError::InvalidTerminator),
    ] {
        assert_eq!(
            Decoder::default().decode(&mut BytesMut::from(wire)),
            Err(expected)
        );
    }
    for limits in [
        DecoderLimits {
            max_arguments: 0,
            ..NORMAL
        },
        DecoderLimits {
            max_bulk_bytes: 0,
            ..NORMAL
        },
        DecoderLimits {
            max_frame_bytes: 0,
            ..NORMAL
        },
        DecoderLimits {
            max_header_bytes: 3,
            ..NORMAL
        },
    ] {
        assert!(matches!(
            Decoder::new(limits),
            Err(DecodeError::InvalidLimits)
        ));
    }
}

#[test]
fn replay_synthetic_corpus_v1() {
    let manifest = include_str!("../../../tests/fixtures/resp2-corpus/manifest.tsv");
    assert!(manifest.starts_with("# corpus-v1 generator-v1; synthetic only\n"));
    let mut count = 0;
    for line in manifest.lines().filter(|line| !line.starts_with('#')) {
        let [name, mode, class, complete, schedule, hash, hex, provenance]: [&str; 8] =
            line.split('\t').collect::<Vec<_>>().try_into().unwrap();
        let limits = match mode {
            "normal" => NORMAL,
            "pending" => PENDING,
            "small" => SMALL,
            _ => panic!("unknown limits: {mode}"),
        };
        assert_eq!(hash.len(), 64);
        assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(!provenance.is_empty());
        let wire: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        assert!(wire.len() <= 64);
        let chunks: Vec<usize> = schedule
            .split(',')
            .map(|size| size.parse().unwrap())
            .collect();
        let outcome = stream(&wire, &chunks, limits);
        assert_eq!(outcome, stream(&wire, &[wire.len()], limits), "{name}");
        assert_eq!(
            outcome,
            stream(&wire, &vec![1; wire.len()], limits),
            "{name}"
        );
        let actual = if outcome.terminal {
            "terminal"
        } else if outcome.suffix.is_empty() {
            "complete"
        } else {
            "incomplete"
        };
        assert_eq!(actual, class, "{name}");
        assert_eq!(
            outcome.requests.len(),
            complete.parse::<usize>().unwrap(),
            "{name}"
        );
        count += 1;
    }
    assert_eq!(count, 19);
}
