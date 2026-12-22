use bytes::BytesMut;

use crate::{
    decoder_reference::reference,
    protocol::{Decoder, DecoderLimits},
};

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

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    requests: Vec<Vec<Vec<u8>>>,
    terminal: bool,
    consumed: usize,
}

fn run(wire: &[u8], schedule: &[usize], limits: DecoderLimits) -> Outcome {
    let mut decoder = Decoder::new(limits).unwrap();
    let mut input = BytesMut::new();
    let mut supplied = 0;
    let mut consumed = 0;
    let mut requests = Vec::new();
    assert!(schedule.len() <= 64);
    assert_eq!(schedule.iter().sum::<usize>(), wire.len());
    for &chunk in schedule {
        input.extend_from_slice(&wire[supplied..supplied + chunk]);
        supplied += chunk;
        loop {
            let capacity = input.capacity();
            let expected = reference(&wire[consumed..supplied], limits);
            match (expected, decoder.decode(&mut input)) {
                (Ok(Some((length, args))), Ok(Some(request))) => {
                    let actual = request.into_args();
                    assert_eq!(actual.len(), args.len());
                    assert!(actual.capacity() <= limits.max_arguments.next_power_of_two().max(4));
                    for (actual, expected) in actual.into_iter().zip(&args) {
                        assert_eq!(actual.as_ref(), expected);
                        if !actual.is_empty() {
                            let len = actual.len();
                            let owned = actual.try_into_mut().expect("unique argument backing");
                            assert_eq!(owned.capacity(), len);
                        }
                    }
                    consumed += length;
                    assert_eq!(&input[..], &wire[consumed..supplied]);
                    requests.push(args);
                }
                (Ok(None), Ok(None)) => {
                    for _ in 0..3 {
                        assert_eq!(&input[..], &wire[consumed..supplied]);
                        assert_eq!(input.capacity(), capacity);
                        assert!(decoder.decode(&mut input).unwrap().is_none());
                    }
                    assert_eq!(&input[..], &wire[consumed..supplied]);
                    assert_eq!(input.capacity(), capacity);
                    break;
                }
                (Err(()), Err(_)) => {
                    assert_eq!(&input[..], &wire[consumed..supplied]);
                    assert_eq!(input.capacity(), capacity);
                    return Outcome {
                        requests,
                        terminal: true,
                        consumed,
                    };
                }
                (expected, actual) => panic!("decoder oracle mismatch: {expected:?} vs {actual:?}"),
            }
        }
    }
    Outcome {
        requests,
        terminal: false,
        consumed,
    }
}

// Input format v1: mode byte, number of chunk descriptors (0..63),
// descriptor bytes (length minus one), then raw request stream. The final
// fragment contains the remaining bytes. Short inputs are valid empty streams.
pub fn check(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let limits = match mode % 3 {
        0 => NORMAL,
        1 => PENDING,
        _ => SMALL,
    };
    let (&count, rest) = rest.split_first().unwrap_or((&0, &[]));
    let descriptors = usize::from(count).min(63).min(rest.len());
    let (sizes, wire) = rest.split_at(descriptors);
    let mut schedule = Vec::new();
    let mut left = wire.len();
    for &size in sizes {
        let chunk = (usize::from(size) + 1).min(left);
        schedule.push(chunk);
        left -= chunk;
    }
    schedule.push(left);
    let complete = run(wire, &[wire.len()], limits);
    assert_eq!(complete, run(wire, &schedule, limits));
    if wire.len() <= 64 {
        assert_eq!(complete, run(wire, &vec![1; wire.len()], limits));
    }
}
