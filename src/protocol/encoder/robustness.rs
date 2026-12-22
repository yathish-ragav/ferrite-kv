use super::*;
use crate::protocol::robustness::Xorshift64;

const SEED: u64 = 0xd1b54a32d192ed03;
const NORMAL: EncoderLimits = EncoderLimits {
    max_response_bytes: 2_097_152,
    max_array_elements: 1024,
    max_nesting_depth: 8,
};
const SMALL: EncoderLimits = EncoderLimits {
    max_response_bytes: 96,
    max_array_elements: 4,
    max_nesting_depth: 3,
};

// Actual visited nodes, deepest visit and maximum temporary capacity.
thread_local! {
    static WORK: std::cell::Cell<(usize, usize, usize)> = const { std::cell::Cell::new((0, 0, 0)) };
}

pub(super) fn record_node(depth: usize) {
    WORK.update(|(nodes, deepest, capacity)| (nodes + 1, deepest.max(depth), capacity));
}

pub(super) fn record_capacity(capacity: usize) {
    WORK.update(|(nodes, depth, peak)| (nodes, depth, peak.max(capacity)));
}

fn shape(response: &Response) -> (usize, usize) {
    if let Response::Array(items) = response {
        items
            .iter()
            .map(shape)
            .fold((1, 0), |(nodes, depth), (child_nodes, child_depth)| {
                (nodes + child_nodes, depth.max(child_depth + 1))
            })
    } else {
        (1, 0)
    }
}

#[path = "reference.rs"]
mod oracle;
use oracle::{parse, reference};

fn verify(response: &Response, limits: EncoderLimits, prefix: &[u8]) -> bool {
    let expected =
        reference(response, limits, 0).filter(|wire| wire.len() <= limits.max_response_bytes);
    let encoder = Encoder::new(limits).unwrap();
    let mut output = BytesMut::from(prefix);
    let before_capacity = output.capacity();
    let before_pointer = output.as_ptr();
    WORK.set((0, 0, 0));
    let result = encoder.encode(response, &mut output);
    let (nodes, depth, capacity) = WORK.get();
    let (expected_nodes, expected_depth) = shape(response);
    assert!(nodes <= expected_nodes);
    assert!(depth <= expected_depth.min(limits.max_nesting_depth));
    assert!(capacity <= 2 * limits.max_response_bytes);
    match (expected, result) {
        (Some(wire), Ok(())) => {
            assert_eq!(&output[..prefix.len()], prefix);
            assert_eq!(&output[prefix.len()..], wire);
            assert_eq!(
                parse(&output[prefix.len()..], limits).as_ref(),
                Some(response)
            );
            assert!(output.len() - prefix.len() <= limits.max_response_bytes);
            true
        }
        (None, Err(_)) => {
            assert_eq!(&output[..], prefix);
            assert_eq!(output.capacity(), before_capacity);
            assert_eq!(output.as_ptr(), before_pointer);
            false
        }
        (expected, actual) => panic!(
            "oracle mismatch: expected success={}, actual={actual:?}",
            expected.is_some()
        ),
    }
}

fn generate(rng: &mut Xorshift64, remaining: &mut usize, depth: usize) -> Response {
    *remaining -= 1;
    match rng.below(if depth < 10 { 8 } else { 6 }) {
        0 => Response::Null,
        1 => Response::integer(rng.next() as i64),
        2 => Response::simple_string(b"OK".as_slice()),
        3 => Response::error(b"ERR synthetic".as_slice()),
        4 => {
            let len = rng.below(65);
            Response::bulk(rng.bytes(len))
        }
        5 => Response::simple_string(if rng.below(2) == 0 {
            b"bad\r".as_slice()
        } else {
            b"bad\n".as_slice()
        }),
        _ => {
            let count = rng.below(8);
            let mut items = Vec::new();
            for _ in 0..count {
                if *remaining == 0 {
                    break;
                }
                items.push(generate(rng, remaining, depth + 1));
            }
            Response::array(items)
        }
    }
}

fn nested(depth: usize, leaf: Response) -> Response {
    (0..depth).fold(leaf, |inner, _| Response::array(vec![inner]))
}

#[test]
fn generated_encoder_v1() {
    let mut rng = Xorshift64(SEED);
    let mut accepted = 0;
    for index in 0..10_000 {
        let limits = if index % 2 == 0 { NORMAL } else { SMALL };
        let response = match (index / 2) % 8 {
            0 => Response::integer(i64::MIN),
            1 => Response::integer(i64::MAX),
            2 => nested(rng.below(11), Response::Null),
            3 => Response::array(vec![
                Response::bulk(rng.bytes(64)),
                Response::array(vec![Response::error(b"late\ninvalid".as_slice())]),
            ]),
            4 => Response::array(vec![Response::Null, Response::bulk(Bytes::new())]),
            _ => generate(&mut rng, &mut 128, 0),
        };
        let (nodes, depth) = shape(&response);
        assert!(nodes <= 128 && depth <= 10);
        let prefix = rng.bytes(index % 33);
        let result = std::panic::catch_unwind(|| verify(&response, limits, &prefix));
        match result {
            Ok(success) => accepted += usize::from(success),
            Err(_) => panic!("encoder v1 seed={SEED:#x} index={index} limits={limits:?}"),
        }
    }
    eprintln!(
        "encoder v1 seed={SEED:#x} cases=10000 accepted={accepted} rejected={}",
        10_000 - accepted
    );
    assert!(accepted > 0 && accepted < 10_000);
}

#[test]
fn encoder_golden_and_limit_edges() {
    for (response, wire) in [
        (Response::simple_string("OK"), b"+OK\r\n".as_slice()),
        (Response::error("ERR synthetic"), b"-ERR synthetic\r\n"),
        (Response::integer(i64::MIN), b":-9223372036854775808\r\n"),
        (Response::integer(i64::MAX), b":9223372036854775807\r\n"),
        (
            Response::bulk(b"\0\xff\r\n".as_slice()),
            b"$4\r\n\0\xff\r\n\r\n",
        ),
        (
            Response::array(vec![Response::Null, Response::bulk(Bytes::new())]),
            b"*2\r\n$-1\r\n$0\r\n\r\n",
        ),
    ] {
        assert_eq!(reference(&response, NORMAL, 0).unwrap(), wire);
        assert_eq!(parse(wire, NORMAL), Some(response.clone()));
        assert!(verify(&response, NORMAL, b"prior"));
    }
    for count in [1023, 1024, 1025] {
        let response = Response::array(vec![Response::Null; count]);
        assert_eq!(verify(&response, NORMAL, b"prior"), count <= 1024);
    }
    for depth in [7, 8, 9] {
        let response = nested(depth, Response::integer(0));
        assert_eq!(verify(&response, NORMAL, b"prior"), depth <= 8);
    }
    for size in [
        NORMAL.max_response_bytes - 1,
        NORMAL.max_response_bytes,
        NORMAL.max_response_bytes + 1,
    ] {
        let response = Response::bulk(vec![0xff; size - 12]);
        assert_eq!(reference(&response, NORMAL, 0).unwrap().len(), size);
        assert_eq!(
            verify(&response, NORMAL, b"prior"),
            size <= NORMAL.max_response_bytes
        );
    }
    for limits in [
        EncoderLimits {
            max_response_bytes: 0,
            ..NORMAL
        },
        EncoderLimits {
            max_array_elements: 0,
            ..NORMAL
        },
        EncoderLimits {
            max_nesting_depth: 0,
            ..NORMAL
        },
    ] {
        assert!(matches!(
            Encoder::new(limits),
            Err(EncodeError::InvalidLimits)
        ));
    }
    for line in [Response::simple_string("\r"), Response::error("\n")] {
        let response = Response::array(vec![Response::bulk(vec![0; 512]), nested(2, line)]);
        let mut output = BytesMut::from("existing");
        assert_eq!(
            Encoder::default().encode(&response, &mut output),
            Err(EncodeError::InvalidLineValue)
        );
        assert_eq!(&output[..], b"existing");
        assert!(!verify(&response, NORMAL, b"existing"));
    }
}

#[test]
fn m7f_reliability_scratch_and_reused_output_bound() {
    // Use the schema's worst-case body allowance (including slack) and the
    // real transactional encoder, including its existing work instrumentation.
    let mut body = String::new();
    body.try_reserve_exact(3188).unwrap();
    body.extend(std::iter::repeat_n('9', 3188));
    let body_capacity = body.capacity();
    let response = Response::bulk(body);
    for capacity in [
        0,
        1,
        128,
        2048,
        3187,
        4096,
        8192,
        DEFAULT_MAX_RESPONSE_BYTES,
    ] {
        let mut output = BytesMut::with_capacity(capacity);
        let before = output.capacity();
        WORK.set((0, 0, 0));
        Encoder::default().encode(&response, &mut output).unwrap();
        let (nodes, depth, scratch) = WORK.get();
        assert_eq!((nodes, depth), (1, 0));
        assert!(output.len() <= 8192);
        let new_allocation = if output.capacity() > before {
            output.capacity()
        } else {
            0
        };
        // Allow for the bulk handle and temporary decimal length allocation.
        assert!(body_capacity + scratch + new_allocation + 256 <= 32 * 1024);
    }
}
